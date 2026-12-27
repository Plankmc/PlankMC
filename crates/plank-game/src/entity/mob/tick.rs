//! The mob tick (M11a design §5 LT): the living base tick, `aiStep`, `serverAiStep`, `Mob
//! .aiStep`, the body rotation, and Paper's inactive tick (design D12).
//!
//! # The active tick ([`tick`], research A1)
//!
//! The mob's AI leaves the record for the whole tick (design §3.1 rule 1,
//! [`super::MobTickScratch::detached`]) and comes back only when the record is still there and
//! the mob is not dying; its inbox ([`super::state::MobState::ai_inbox`]) is drained first and
//! the block updates kept for it ([`super::MobTickScratch::pending`]) are flushed into its
//! navigation (rule 3). In order:
//!
//! 1. the base tick ([`base_tick`]): the equipment enchantments' `tick` effects, the fluid
//!    update, burning, lava halving the fall distance, the void (4 `out_of_world` damage),
//!    the on-fire flag; then for a live mob suffocation, air and drowning, and the
//!    location-changed enchantment effects when the mob enters a new block; the hurt time
//!    and damage cooldown, `tickDeath`
//!    ([`super::death::tick_death`]), the attacker memories' expiry, the effects, the old head
//!    and body yaw; then `Mob.baseTick`'s ambient roll ([`super::sounds::tick_ambient`]);
//!    then `LivingEntity.tick`'s item use update
//!    ([`crate::inventory::use_state::updating_using_item`]: a bow's draw counts down);
//! 2. `aiStep`: the species' early part ([`super::kinds::pre_ai_step`]: the witch's drinking),
//!    the jump delay, the small-motion cut, the input decay; `serverAiStep` when
//!    alive and not `NoAI` ([`server_ai_step`]); the jump (with Paper's `entity.jump` hook);
//!    the travel through TR's [`crate::living::travel::travel_stored`] (not for `NoAI`) with
//!    its landing's fall damage; the block effects; freezing; pushing
//!    ([`super::push::push_entities`]); then `Mob.aiStep`: sunburn ([`sunburn`], design D10),
//!    pickup (ZS), [`super::kinds::ai_step`] and [`super::breeding::ai_step`] (GL);
//! 3. the body rotation (`tickHeadTurn` → `BodyRotationControl`), and every 5 ticks
//!    `updateControlFlags` (a controlling mob passenger or a boat takes goal flags).
//!
//! `serverAiStep`: `noActionTime + 1`; nothing more for an unaware mob (Paper); the sensing
//! cache cleared; the target then goal selectors (full ticks or the alternate every-tick goals,
//! [`crate::entity::ai::goal::selector::tick_selectors`]); the navigation; the species' custom
//! step (brains); the move, look and jump controls.
//!
//! # The inactive tick ([`inactive_tick`], design D12)
//!
//! A villager first does its own part (`inactive_villager_step`: it keeps thinking). Then
//! `noActionTime + 1`; for an aware mob, the goal selector's every-third full tick and the
//! target selector's ([`crate::entity::ai::goal::selector::inactive_tick_selectors`]); then an
//! ageable mob ages one step toward 0 ([`super::breeding::age_step`]: alive, and a baby only
//! when not age-locked), aware or not. No sensing reset, navigation, controls or travel, and
//! no brain for any other mob than the villager (piglins, axolotls, goats, allays, wardens
//! and the rest have no `inactiveTick` of their own in Paper).
//!
//! # Gaps
//!
//! The combat tracker of a mob, the yaw wrap fix-ups (`yRotO`
//! adjustments), and the impulse of a non-player entity.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use super::MobCtx;
use super::kinds::villager;
use super::species::Species;
use super::state::AiNote;
use crate::entity::ai::control::body_moved;
use crate::entity::ai::goal::selector::{GoalSelector, inactive_tick_selectors, tick_selectors};
use crate::entity::ai::goal::{JUMP, LOOK, MOVE, TARGET};
use crate::entity::ai::{MobAi, Navigator};
use crate::entity::data::DataValue;
use crate::entity::events::EntityEvent;
use crate::entity::physics::fluid::{self, FluidHeights};
use crate::entity::physics::inside::{self, ContactBody, WorldHost};
use crate::entity::physics::movement::Landing;
use crate::entity::players::{NoPlayers, PlayerPort};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityCombust, EntityJump};
use crate::living::damage::DamageSource;
use crate::living::travel::{self, Drive, TravelInput};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `getMaxAirSupply` of a mob.
pub const MAX_AIR: i32 = 300;
/// `getTicksRequiredToFreeze`.
pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;
/// Entity event 67 (`EntityEvent.DROWN_PARTICLES`).
pub const DROWN_EVENT: i8 = 67;
/// Entity event 49: the head slot's item broke.
pub const HEAD_BREAK_EVENT: i8 = 49;

// =============================================================================================
// Small helpers
// =============================================================================================

/// Whether the entity type `type_id` is in the entity type tag `tag`.
pub fn type_tagged(type_id: i32, tag: &'static str) -> bool {
    let (Some(tag), Ok(id)) = (
        plank_data::tags::static_tag("minecraft:entity_type", tag),
        u32::try_from(type_id),
    ) else {
        return false;
    };
    tag.contains(id)
}

/// Whether `state` has an effect named `name`.
fn has_effect(living: &crate::living::LivingState, name: &str) -> bool {
    // No effect at all, the usual case, needs no lookup by name.
    !living.effects.is_empty()
        && plank_data::effects::mob_effect_id(name)
            .is_some_and(|id| living.effects.has(u32::from(id)))
}

/// The amplifier of the effect `name`, if active.
pub(crate) fn effect_amplifier(living: &crate::living::LivingState, name: &str) -> Option<i32> {
    if living.effects.is_empty() {
        return None;
    }
    plank_data::effects::mob_effect_id(name).and_then(|id| living.effects.amplifier(u32::from(id)))
}

/// `BlockPos.containing`.
#[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
fn containing(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

/// The stored mob `id`'s record, `None` when gone or another kind.
fn mob_of(world: &dyn BlockWorld, id: i32) -> Option<(&crate::entity::EntityBase, &super::Mob)> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        EntityKind::Mob(mob) => Some((&entity.base, mob)),
        _ => None,
    }
}

/// The stored mob `id`'s record, mutable.
fn mob_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<(&mut crate::entity::EntityBase, &mut super::Mob)> {
    let entity = world.context().entities.get_mut(id)?;
    match &mut entity.kind {
        EntityKind::Mob(mob) => Some((&mut entity.base, mob)),
        _ => None,
    }
}

/// Hurts the stored mob `id` (`hurtServer` through MB's pipeline).
fn hurt_self(world: &mut dyn BlockWorld, id: i32, kind: &str, amount: f32) -> bool {
    super::living::hurt_stored(world, id, &DamageSource::of(kind), amount).hurt
}

/// The entity random as a [`RandomSource`] (item damage draws).
struct EntityRandom<'a>(&'a mut JavaRandom);

impl RandomSource for EntityRandom<'_> {
    fn next_long(&mut self) -> i64 {
        self.0.next_long()
    }
    fn next_int(&mut self) -> i32 {
        self.0.next_int_unbounded()
    }
    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.0.next_int(bound)
    }
    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }
    fn next_double(&mut self) -> f64 {
        self.0.next_double()
    }
}

// =============================================================================================
// The detach pattern
// =============================================================================================

/// Takes the AI of the stored mob `id` out of its record (`None` inside when it has none);
/// `None` when there is no such mob.
#[allow(
    clippy::option_option,
    reason = "the outer `None`: no such mob; the inner one: a mob without an AI"
)]
fn detach(world: &mut dyn BlockWorld, id: i32) -> Option<Option<Box<MobAi>>> {
    let (_, mob) = mob_mut(world, id)?;
    let ai = mob.ai.take();
    world.context().mob_tick.detached = Some(id);
    Some(ai)
}

/// Applies the block updates kept for the detached mob to `navigation` (design §3.1 rule 3:
/// `shouldRecomputePath` → `recomputePath`).
fn flush_pending(
    navigation: &mut crate::entity::ai::navigation::PathNavigation,
    cx: &mut MobCtx<'_>,
) {
    let pending = std::mem::take(&mut cx.world.context().mob_tick.pending);
    for pos in pending {
        recompute_for(navigation, cx, pos);
    }
}

fn recompute_for(
    navigation: &mut crate::entity::ai::navigation::PathNavigation,
    cx: &mut MobCtx<'_>,
    pos: BlockPos,
) {
    let Some(mob_pos) = cx.entity().map(|entity| entity.base.pos) else {
        return;
    };
    if navigation.should_recompute_path(mob_pos, pos) {
        navigation.recompute_path(cx);
    }
}

/// Puts the AI back (rule 1): the inbox is drained into it and the pending block updates
/// flushed; it goes back only when the record is still there and the mob is not dying.
fn reattach(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    ai: Option<Box<MobAi>>,
) {
    world.context().mob_tick.detached = None;
    let Some(mut ai) = ai else {
        world.context().mob_tick.pending.clear();
        return;
    };
    let Some((_, mob)) = mob_mut(world, id) else {
        world.context().mob_tick.pending.clear();
        return;
    };
    let inbox = std::mem::take(&mut mob.mob.ai_inbox);
    let dying = mob.living.is_dead_or_dying();
    let mut cx = MobCtx {
        world: &mut *world,
        players,
        id,
    };
    for note in inbox {
        apply_note(&mut ai, &mut cx, note);
    }
    flush_pending(&mut ai.navigation, &mut cx);
    if dying {
        return;
    }
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.ai = Some(ai);
    }
}

/// Puts the AI of the stored vehicle `id` back after its controlling rider's step borrowed it
/// ([`crate::entity::ai::with_cx`], MR), applying the notes written to it meanwhile; it goes
/// back only when the record is still there and the vehicle is not dying (as [`reattach`]).
pub(crate) fn give_back_ai(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    mut ai: Box<MobAi>,
) {
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    let inbox = std::mem::take(&mut mob.mob.ai_inbox);
    let dying = mob.living.is_dead_or_dying();
    let mut cx = MobCtx {
        world: &mut *world,
        players,
        id,
    };
    for note in inbox {
        apply_note(&mut ai, &mut cx, note);
    }
    if dying {
        return;
    }
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.ai = Some(ai);
    }
}

/// One [`AiNote`] written while the AI was out.
fn apply_note(ai: &mut MobAi, cx: &mut MobCtx<'_>, note: AiNote) {
    match note {
        AiNote::SetMemory(memory, value, ttl) => {
            if let Some(brain) = ai.brain.as_deref_mut() {
                match ttl {
                    Some(ttl) => brain.memories.set_with_expiry(memory, value, ttl),
                    None => brain.memories.set(memory, value),
                }
            }
        }
        AiNote::EraseMemory(memory) => {
            if let Some(brain) = ai.brain.as_deref_mut() {
                brain.memories.erase(memory);
            }
        }
        AiNote::BlockUpdated(pos) => recompute_for(&mut ai.navigation, cx, pos),
        AiNote::Equipped(slot) => super::kinds::on_equip(Some(ai), cx, slot),
        AiNote::StopNavigation => crate::entity::ai::Navigator::stop(&mut ai.navigation),
    }
}

// =============================================================================================
// The active tick
// =============================================================================================

/// One tick of the active mob `id` (after its `commonTick`), in the order of A1; see the
/// module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    // The species' own tick before the living tick (M11b: the creeper's swell, which may
    // explode it; the slime's squish step; the pufferfish's puff).
    if super::kinds::pre_tick(&mut MobCtx {
        world: &mut *world,
        players: &mut *players,
        id,
    }) {
        return;
    }
    let Some(mut ai) = detach(world, id) else {
        return;
    };
    run(world, players, id, ai.as_deref_mut());
    // The species' own tick after the living tick (M11b: the spider's climbing flag, the
    // slime's landing squish, the bat's tail, a schooling fish's school check).
    super::kinds::post_tick(&mut MobCtx {
        world: &mut *world,
        players: &mut *players,
        id,
    });
    reattach(world, players, id, ai);
    // `Mob.tick`'s last line in 26.4: the look control works again.
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.body.override_look_control = false;
    }
}

/// The stuck arrows and stingers of the stored mob `id` fall out one by one, their synched
/// counts following.
fn decay_stuck(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if !crate::living::arrows::tick(&mut mob.living) {
        return;
    }
    let counts = [
        ("DATA_ARROW_COUNT_ID", mob.living.arrow_count),
        ("DATA_STINGER_COUNT_ID", mob.living.stinger_count),
    ];
    let type_id = entity.base.type_id;
    for (name, count) in counts {
        if let Some(slot) = crate::entity::data::index(type_id, name) {
            entity
                .base
                .data
                .set_typed(type_id, slot, DataValue::Int(count));
        }
    }
}

/// The tick with the AI out of the record.
fn run(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    mut ai: Option<&mut MobAi>,
) {
    let Some(fluids) = base_tick(world, id) else {
        return;
    };
    // `Entity.baseTick`'s leash tick (M11d LD), before `aiStep` moves the mob.
    super::leash::tick(world, players, id, ai.as_deref_mut());
    // `LivingEntity.tick`: `updatingUsingItem` (a skeleton's bow draw counts down; another
    // item in the hand stops the use).
    super::living::with_living(world, id, |state, ctx| {
        crate::inventory::use_state::updating_using_item(state, ctx);
    });
    // `KineticWeapon.damageEntities`, the use tick of a charging mob.
    super::stab::kinetic_charge(world, players, id);
    decay_stuck(world, id);
    // `detectEquipmentUpdates`: the item attribute modifiers of changed slots (ZS), and
    // `LivingEntity.onAttributeUpdated` refreshes the dimensions of a scale change at once.
    let (refreshed, changed) = world.context().entities.get_mut(id).map_or(
        (false, Vec::new()),
        super::equipment::apply_attribute_changes_with,
    );
    if refreshed {
        world.context().entities.moved(id);
    }
    // `collectEquipmentChanges`' second loop: a newly equipped stack runs its location
    // effects at once (the old stacks were stopped inside the detect step).
    if !changed.is_empty() {
        activate_equipment_location(world, id, &changed);
        record_worn_equipment(world, id, &changed);
    }
    // `LivingEntity.onAttributeUpdated` for `SCALE` refreshes the dimensions: a stale
    // box (a scale changed by an effect, an equipment modifier or a command since the
    // box was set) is refreshed before the mob travels.
    let stale = mob_of(world.as_dyn(), id).is_some_and(|(base, mob)| {
        let (width, height) = super::box_dimensions(mob, base.type_id);
        width.to_bits() != base.width.to_bits() || height.to_bits() != base.height.to_bits()
    });
    if stale {
        super::refresh_dimensions_world(world, id);
    }
    if mob_of(world.as_dyn(), id).is_none() {
        return;
    }
    // `LivingEntity.tick`: a body that cannot interact with the level, or whose bed is gone,
    // gets up.
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut *players,
        id,
    };
    if cx.is_sleeping() && (!cx.is_alive() || !cx.bed_exists()) {
        cx.stop_sleeping();
    }
    ai_step(world, players, id, ai.as_deref_mut(), fluids);
    let game_time = world.game_time();
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    if let Some(ai) = ai {
        // `tickHeadTurn`: the body rotation control.
        let max_head_y_rot = super::kinds::max_head_yaw(mob);
        let moved = body_moved(base.old_pos, base.pos);
        let yaw = base.yaw;
        let tick_count = base.tick_count;
        let mut body = mob.mob.body;
        // A scared armadillo's body control does nothing (CC); a shulker's never does
        // (M11c1 GS: `ShulkerBodyRotationControl`).
        if super::kinds::phantom::is_phantom(&mob.species) {
            // M11c1 PH: `PhantomBodyRotationControl`: the head takes the body's yaw, the body
            // the mob's.
            body.head_yaw = body.body_yaw;
            body.body_yaw = yaw;
        } else if !super::kinds::armadillo::body_rotation_frozen(mob)
            && !super::kinds::shulker::is_shulker(&mob.species)
            && !super::kinds::creaking::body_rotation_frozen(mob)
            && !super::kinds::camel::body_rotation_frozen(mob, game_time)
        {
            ai.body.tick(&mut body, yaw, moved, max_head_y_rot);
        }
        if let Some((_, mob)) = mob_mut(world, id) {
            mob.mob.body.head_yaw = body.head_yaw;
            mob.mob.body.body_yaw = body.body_yaw;
            // `Armadillo.tick` after the living tick: the head back on the body while scared.
            super::kinds::armadillo::clamp_head_rotation_to_body(mob);
        }
        // `Mob.tick`'s tail.
        if tick_count % 5 == 0 {
            update_control_flags(world.as_dyn(), id, &mut ai.goals);
        }
    }
}

/// `updateControlFlags` of the stored mob `id`: a mob passenger that controls it takes its move,
/// jump and look goals, a boat it sits in its jump goals. `Ravager`'s own excepts a raider on
/// its back and sets the target flag too.
fn update_control_flags(world: &dyn BlockWorld, id: i32, goals: &mut GoalSelector) {
    let entities = &world.context_ref().entities;
    let Some(entity) = entities.get(id) else {
        return;
    };
    let ravager = matches!(
        &entity.kind,
        EntityKind::Mob(mob) if matches!(mob.species, Species::Ravager(_))
    );
    let raider_rides = || {
        let rider = entity.base.passenger_ids.first();
        rider
            .and_then(|rider| entities.get(*rider))
            .is_some_and(|rider| type_tagged(rider.base.type_id, "minecraft:raiders"))
    };
    let free = !crate::entity::mount::controlled_by_mob(world, entity) || ravager && raider_rides();
    let in_boat = entity
        .base
        .vehicle
        .is_some_and(|vehicle| crate::entity::vehicle::boat::is_boat(world, vehicle));
    goals.set_flag(MOVE | LOOK, free);
    goals.set_flag(JUMP, free && !in_boat);
    if ravager {
        goals.set_flag(TARGET, free);
    }
}

/// The living base tick of the stored mob `id` (see the module documentation). Returns the
/// fluids it is in, `None` once the mob left the store.
pub fn base_tick(world: &mut dyn BlockWorld, id: i32) -> Option<FluidHeights> {
    // `LivingEntity.baseTick` on the first tick: a sleeper goes back onto its bed, or gets
    // up when there is none.
    if mob_of(world.as_dyn(), id).is_some_and(|(base, _)| base.tick_count <= 1) {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        if cx.is_sleeping() && !cx.set_pos_to_bed() {
            cx.stop_sleeping();
        }
    }
    // `LivingEntity.baseTick`: the equipment enchantments' `tick` effects first.
    enchant_tick_effects(world, id);
    let pre_tick_air = mob_of(world.as_dyn(), id)?.0.air;
    // `Entity.baseTick`: last tick's powder snow flag becomes `wasInPowderSnow`.
    if let Some((base, _)) = mob_mut(world, id) {
        base.was_in_powder_snow = base.in_powder_snow;
        base.in_powder_snow = false;
    }
    // `Entity.baseTick`.
    let fluids = fluid::update_fluid_state(world, EntityRef::Stored(id));
    let mut body = ContactBody::of_stored(world.as_dyn(), id)?;
    let before = body.clone();
    inside::burn_tick(&mut WorldHost(world), &mut body, fluids.in_lava);
    // 26.4's fluid multiplier replaces this halving (the base tick no longer touches the
    // fall distance).
    if fluids.in_lava && plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        body.fall_distance *= 0.5;
    }
    inside::write_back(world, &before, &body);
    let (base, _) = mob_of(world.as_dyn(), id)?;
    if base.pos.y < f64::from(world.min_y() - 64)
        || world
            .context_ref()
            .environment
            .at_nether_ceiling_void(base.pos.y)
    {
        // `LivingEntity.onBelowWorld` (Paper's ceiling branch included).
        hurt_self(world, id, "minecraft:out_of_world", 4.0);
    }
    sync_on_fire_flag(world, id);
    // `LivingEntity.baseTick`.
    let (_, mob) = mob_of(world.as_dyn(), id)?;
    if mob.living.health > 0.0 {
        let eyes = super::MobCtx {
            world: &mut *world,
            players: &mut NoPlayers,
            id,
        }
        .eye_pos();
        // `LivingEntity.isInWall` is false for a sleeping body.
        let (width, asleep) = mob_of(world.as_dyn(), id).map_or((0.0, false), |(base, mob)| {
            (base.width, mob.mob.sleeping_pos.is_some())
        });
        if !asleep && is_in_wall(world.as_dyn(), eyes, width) {
            hurt_self(world, id, "minecraft:in_wall", 1.0);
        }
        tick_air(world, id, eyes);
    }
    // `LivingEntity.baseTick`'s `onChangedBlock`: the location-based enchantment effects
    // when the mob enters a new block.
    location_changed_effects(world, id);
    let (tick_count, dying) = {
        let (base, mob) = mob_mut(world, id)?;
        let living = &mut mob.living;
        if living.hurt_time > 0 {
            living.hurt_time -= 1;
        }
        if living.damage_cooldown > 0 {
            living.damage_cooldown -= 1;
        }
        (base.tick_count, living.is_dead_or_dying())
    };
    if dying && super::death::tick_death(world, id) {
        return None;
    }
    expire_attackers(world, id, tick_count);
    super::living::tick_effects(world, id);
    let (_, mob) = mob_mut(world, id)?;
    let body = &mut mob.mob.body;
    body.old_head_yaw = body.head_yaw;
    body.old_body_yaw = body.body_yaw;
    // `Mob.baseTick`.
    super::sounds::tick_ambient(world, id);
    // `WaterAnimal.baseTick`'s and `AgeableWaterCreature.baseTick`'s air supply (FI, AQ).
    super::kinds::after_base_tick(world, id, pre_tick_air, fluids.in_water);
    mob_of(world.as_dyn(), id)?;
    Some(fluids)
}

/// The equipment of the stored mob `id` in [`crate::enchant::EQUIPMENT_ORDER`], cloned.
fn mob_equipment(world: &dyn BlockWorld, id: i32) -> Option<Vec<ItemStack>> {
    mob_of(world, id).map(|(_, mob)| mob.mob.equipment.0.to_vec())
}

/// `EnchantmentHelper.tickEffects` of the stored mob `id`: every `tick` effect of its
/// equipment, applied at once (a no-op mob with empty equipment draws nothing).
fn enchant_tick_effects(world: &mut dyn BlockWorld, id: i32) {
    let Some(equipment) = mob_equipment(world.as_dyn(), id) else {
        return;
    };
    if equipment.iter().all(ItemStack::is_empty) {
        return;
    }
    let Some(facts) =
        crate::enchant::location::facts_from_world(world.as_dyn(), EntityRef::Stored(id))
    else {
        return;
    };
    let mut entity_random = world.context_ref().entity_random.clone();
    let outcomes = crate::enchant::location::with_level_random(world, |world, level_random| {
        crate::enchant::location::run_tick_effects(
            world,
            &facts,
            &equipment,
            level_random,
            &mut entity_random,
        )
    });
    world.context().entity_random = entity_random;
    apply_enchant_outcomes(world, id, outcomes);
}

/// `handleEquipmentChanges` records the very stacks the location effects just ran on, so
/// what they wore off (Soul Speed's boots) is no further change. A stack that broke already
/// lost its modifiers and set what the viewers are sent ([`damage_mob_equipment`]).
fn record_worn_equipment(
    world: &mut dyn BlockWorld,
    id: i32,
    changed: &[(EquipmentSlot, ItemStack)],
) {
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    for (slot, _) in changed {
        let worn = mob.mob.equipment.get(*slot).clone();
        if !worn.is_empty() {
            mob.mob.applied_equipment.set(*slot, worn);
        }
    }
}

/// `EnchantmentHelper.runLocationChangedEffects(level, current, this, slot)` for each
/// newly equipped slot of the detect step: the slot's location effects run at once, not
/// at the next block change.
fn activate_equipment_location(
    world: &mut dyn BlockWorld,
    id: i32,
    changed: &[(EquipmentSlot, ItemStack)],
) {
    let Some(equipment) = mob_equipment(world.as_dyn(), id) else {
        return;
    };
    let Some(facts) =
        crate::enchant::location::facts_from_world(world.as_dyn(), EntityRef::Stored(id))
    else {
        return;
    };
    let mut location = match mob_mut(world, id) {
        Some((_, mob)) => std::mem::take(&mut mob.mob.location),
        None => return,
    };
    let mut entity_random = world.context_ref().entity_random.clone();
    let mut outcomes = Vec::new();
    for (slot, stack) in changed {
        if stack.is_empty() || crate::attribute::equipment::is_broken(stack) {
            continue;
        }
        outcomes.extend(crate::enchant::location::with_level_random(
            world,
            |world, level_random| {
                crate::enchant::location::run_location_changed_slot(
                    world,
                    &facts,
                    *slot,
                    &equipment,
                    &mut location,
                    level_random,
                    &mut entity_random,
                )
            },
        ));
    }
    world.context().entity_random = entity_random;
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.location = location;
    }
    apply_enchant_outcomes(world, id, outcomes);
}

/// `EnchantmentHelper.runLocationChangedEffects` of the stored mob `id`, run when it
/// enters a new block while alive (`LivingEntity.baseTick`'s `onChangedBlock`).
fn location_changed_effects(world: &mut dyn BlockWorld, id: i32) {
    run_location_changed_effects(world, id, false);
}

/// `LivingEntity.checkFallDamage`'s `onChangedBlock`: a landing reruns the location
/// effects even inside the same block (and leaves `lastPos` alone, so the next base
/// tick in a new block runs them again, as vanilla does).
pub(crate) fn location_changed_on_landing(world: &mut dyn BlockWorld, id: i32) {
    run_location_changed_effects(world, id, true);
}

fn run_location_changed_effects(world: &mut dyn BlockWorld, id: i32, on_landing: bool) {
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    if mob.living.health <= 0.0 {
        return;
    }
    let block = containing(base.pos.x, base.pos.y, base.pos.z);
    if !on_landing && mob.mob.last_block == Some(block) {
        return;
    }
    if !on_landing && let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.last_block = Some(block);
    }
    let Some(equipment) = mob_equipment(world.as_dyn(), id) else {
        return;
    };
    let Some(facts) =
        crate::enchant::location::facts_from_world(world.as_dyn(), EntityRef::Stored(id))
    else {
        return;
    };
    let mut location = match mob_mut(world, id) {
        Some((_, mob)) => std::mem::take(&mut mob.mob.location),
        None => return,
    };
    let mut entity_random = world.context_ref().entity_random.clone();
    let outcomes = crate::enchant::location::with_level_random(world, |world, level_random| {
        crate::enchant::location::run_location_changed(
            world,
            &facts,
            &equipment,
            &mut location,
            level_random,
            &mut entity_random,
        )
    });
    world.context().entity_random = entity_random;
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.location = location;
    }
    apply_enchant_outcomes(world, id, outcomes);
    // `SulfurCube.onChangedBlock`'s own archetype location effects (26.4's cold disk).
    super::kinds::sulfur_cube::cold_disk_on_changed_block(world, id);
}

/// Applies what a mob's tick and location enchantment effects asked, as the player tick
/// applies them: modifiers, fire, hurts and mob effects at once, item damage through
/// Unbreaking on the mob's own equipment, sounds and particles as world events.
fn apply_enchant_outcomes(
    world: &mut dyn BlockWorld,
    id: i32,
    outcomes: Vec<crate::enchant::location::EnchantOutcome>,
) {
    use crate::enchant::location::EnchantOutcome;

    for outcome in outcomes {
        match outcome {
            EnchantOutcome::AddModifier {
                attribute,
                modifier,
            } => {
                if let Some((_, mob)) = mob_mut(world, id) {
                    mob.living
                        .attributes
                        .add_modifier(&attribute, modifier, false);
                }
            }
            EnchantOutcome::RemoveModifier {
                attribute,
                modifier,
            } => {
                if let Some((_, mob)) = mob_mut(world, id) {
                    mob.living
                        .attributes
                        .remove_modifier(&attribute, &modifier.id);
                }
            }
            EnchantOutcome::Ignite { seconds } => {
                #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
                let ticks = (seconds * 20.0) as i32;
                if let Some(entity) = world.context().entities.get_mut(id)
                    && entity.base.remaining_fire_ticks < ticks
                {
                    entity.base.remaining_fire_ticks = ticks;
                }
            }
            EnchantOutcome::Damage { kind, amount } => {
                hurt_self(world, id, &kind, amount);
            }
            EnchantOutcome::ItemDamage { slot, amount } => {
                damage_mob_equipment(world, id, slot, amount);
            }
            EnchantOutcome::MobEffect {
                effect,
                duration,
                amplifier,
            } => {
                super::living::give_effect(
                    world,
                    id,
                    crate::living::effects::MobEffectInstance::new(effect, duration, amplifier),
                );
            }
            EnchantOutcome::Particles {
                particle,
                pos,
                velocity,
                speed,
            } => {
                crate::enchant::location::push_particles(world, particle, pos, velocity, speed);
            }
            EnchantOutcome::Sound {
                sound,
                pos,
                volume,
                pitch,
            } => {
                let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
                    continue;
                };
                if base.silent {
                    continue;
                }
                let source = mob.sound_source();
                if let Some(sound_id) =
                    plank_items::registry::id_of("minecraft:sound_event", &sound)
                {
                    world
                        .context()
                        .events
                        .push(crate::world::events::WorldEvent::Sound {
                            sound: sound_id,
                            source,
                            pos: [pos.x, pos.y, pos.z],
                            volume,
                            pitch,
                            except: None,
                        });
                }
            }
        }
    }
}

/// `change_item_damage` of a mob's own tick and location effects on `slot`: the stack
/// wears through Unbreaking (a broken piece leaves the slot).
fn damage_mob_equipment(world: &mut dyn BlockWorld, id: i32, slot: EquipmentSlot, amount: i32) {
    if amount == 0 {
        return;
    }
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    let mut stack = mob.mob.equipment.get(slot).clone();
    if stack.is_empty() {
        return;
    }
    let before = stack.clone();
    let outcome = crate::inventory::durability::hurt_and_break(
        &mut stack,
        amount,
        false,
        &mut world.context().random,
    );
    if outcome == crate::inventory::durability::Durability::Unchanged {
        return;
    }
    let broke = outcome == crate::inventory::durability::Durability::Broke;
    if broke {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: crate::living::damage::break_event(slot),
            });
    }
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.equipment.set(slot, stack);
        if broke {
            // `onEquippedItemBroken`: the broken stack's modifiers and location effects
            // leave now, and the next `set_equipment` sends the emptied slot.
            crate::attribute::equipment::apply_change(
                &mut mob.living.attributes,
                slot,
                &before,
                &ItemStack::EMPTY,
            );
            mob.mob.last_sent_equipment.set(slot, before.clone());
            let stopped = crate::enchant::location::stop_location_based_effects(
                slot,
                &before,
                &mut mob.mob.location,
            );
            for outcome in stopped {
                if let crate::enchant::location::EnchantOutcome::RemoveModifier {
                    attribute,
                    modifier,
                } = outcome
                {
                    mob.living
                        .attributes
                        .remove_modifier(&attribute, &modifier.id);
                }
            }
        }
    }
}

/// The on-fire shared flag (bit 0 of `DATA_SHARED_FLAGS_ID`) follows the fire ticks.
fn sync_on_fire_flag(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let base = &mut entity.base;
    let Some(index) = crate::entity::data::index(base.type_id, "DATA_SHARED_FLAGS_ID") else {
        return;
    };
    let old = match base.data.get(index) {
        Some(DataValue::Byte(flags)) => Some(*flags),
        _ => None,
    };
    let flags = old.unwrap_or(0);
    let flags = if base.remaining_fire_ticks > 0 {
        flags | 1
    } else {
        flags & !1
    };
    if old.is_some() || flags != 0 {
        base.data.set(index, DataValue::Byte(flags));
    }
}

/// `Entity.isInWall` of an entity `width` wide with its eyes at `eyes`: a box 0.8 × the width
/// wide and 1e-6 high around the eyes meets the collision shape of a suffocating block.
pub fn is_in_wall(world: &dyn BlockWorld, eyes: Vec3, width: f32) -> bool {
    let half = f64::from(width * 0.8) / 2.0;
    let half_y = 1.0E-6 / 2.0;
    let lo = containing(eyes.x - half, eyes.y - half_y, eyes.z - half);
    let hi = containing(eyes.x + half, eyes.y + half_y, eyes.z + half);
    for x in lo.x..=hi.x {
        for y in lo.y..=hi.y {
            for z in lo.z..=hi.z {
                let state = world.state(BlockPos::new(x, y, z));
                if plank_data::blocks::is_air(state) {
                    continue;
                }
                let Some(physics) = plank_data::physics::state(state) else {
                    continue;
                };
                if !physics.suffocating {
                    continue;
                }
                let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
                let hit = physics.collision_shape().iter().any(|s| {
                    s[0] + fx < eyes.x + half
                        && s[3] + fx > eyes.x - half
                        && s[1] + fy < eyes.y + half_y
                        && s[4] + fy > eyes.y - half_y
                        && s[2] + fz < eyes.z + half
                        && s[5] + fz > eyes.z - half
                });
                if hit {
                    return true;
                }
            }
        }
    }
    false
}

/// The air part of `LivingEntity.baseTick` for a live mob with its eyes at `eyes`: under
/// water (not in a bubble column) a mob that cannot breathe there loses air (`oxygen_bonus`
/// may spare it, one `nextDouble`), and at −20 the air resets to 0 with entity event 67 and 2
/// `drown` damage; otherwise the air refills. The type's [`super::air::Rule`] says who
/// breathes, what is lost and how it comes back.
fn tick_air(world: &mut dyn BlockWorld, id: i32, eyes: Vec3) {
    let eye_block = containing(eyes.x, eyes.y, eyes.z);
    let under_water = fluid::eyes_in_water_at(world.as_dyn(), eyes)
        && crate::blocks::families::state::name(world.state(eye_block))
            != "minecraft:bubble_column";
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let mut air = base.air;
    let old = air;
    let rule = super::air::rule(base.type_id);
    let breathes = type_tagged(base.type_id, "minecraft:can_breathe_under_water")
        || super::air::breathes_by_itself(rule.breath, mob)
        || crate::living::effects::behaviour::has_water_breathing(&mob.living.effects);
    // Underwater the effects refill the air only when they should (`shouldEffectsRefillAirsupply`).
    let refills = !under_water
        || crate::living::effects::behaviour::should_refill_air_supply(&mob.living.effects);
    let oxygen_bonus = mob.living.attributes.value("minecraft:oxygen_bonus");
    let mut drowned = false;
    if under_water && !breathes {
        if rule.loss == super::air::Loss::Usual {
            let spared = oxygen_bonus > 0.0
                && world.context().entity_random.next_double() >= 1.0 / (oxygen_bonus + 1.0);
            if !spared {
                air -= 1;
            }
        }
        if air <= -20 {
            air = 0;
            drowned = true;
        }
    } else if refills && air < rule.max {
        air = match rule.refill {
            super::air::Refill::Steady => (air + 4).min(rule.max),
            super::air::Refill::Full => rule.max,
        };
    }
    if let Some((base, _)) = mob_mut(world, id) {
        base.air = air;
        if air != old
            && let Some(index) = crate::entity::data::index(base.type_id, "DATA_AIR_SUPPLY_ID")
        {
            base.data.set(index, DataValue::Int(air));
        }
    }
    if drowned {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: DROWN_EVENT,
            });
        hurt_self(world, id, "minecraft:drown", 2.0);
    }
    if under_water {
        crate::entity::mount::dismount_submerged(world, id);
    }
}

/// The attacker memories of the base tick: `lastHurtByPlayer` counts down its memory and is
/// forgotten at 0; `lastHurtByMob` is forgotten when that entity is gone or dead, or 100 ticks
/// after the stamp.
fn expire_attackers(world: &mut dyn BlockWorld, id: i32, tick_count: i32) {
    let by_mob = mob_of(world.as_dyn(), id).and_then(|(_, mob)| mob.mob.last_hurt_by_mob);
    let mob_alive = by_mob.is_some_and(|(by, _)| match by {
        EntityRef::Player(player) => world
            .players()
            .iter()
            .any(|p| p.entity_id == player && p.alive),
        EntityRef::Stored(other) => world
            .context_ref()
            .entities
            .get(other)
            .and_then(super::mob_facts)
            .is_some_and(|facts| facts.alive),
    });
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    let state = &mut mob.mob;
    state.last_hurt_by_player = match state.last_hurt_by_player {
        Some((uuid, player, time)) if time > 0 => Some((uuid, player, time - 1)),
        _ => None,
    };
    if let Some((_, stamp)) = state.last_hurt_by_mob
        && (!mob_alive || tick_count.wrapping_sub(stamp) > 100)
    {
        state.last_hurt_by_mob = None;
    }
}

/// `LivingEntity.aiStep` then `Mob.aiStep` of the stored mob `id` (see the module
/// documentation); `fluids` are the base tick's.
fn ai_step(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    ai: Option<&mut MobAi>,
    fluids: FluidHeights,
) {
    // The species' part before `LivingEntity.aiStep` (ES: the enderman's jump reset and
    // persistent anger; WPS: the witch's drinking; FI: `AbstractFish.aiStep`'s flop).
    if mob_of(world.as_dyn(), id).is_some() {
        super::kinds::pre_ai_step(&mut MobCtx {
            world: &mut *world,
            players: &mut *players,
            id,
        });
    }
    let steered =
        crate::entity::riding::controlling_player(world.as_dyn(), &*players, id).is_some();
    let Some((base, mob)) = mob_mut(world, id) else {
        return;
    };
    // `isImmobile`: dead or dying, or (M11c1 IP) a ravager attacking, stunned or roaring, or a
    // horse-family mob eating (grazing) or rearing.
    let dying = mob.living.is_dead_or_dying()
        || super::kinds::ravager::is_immobile(&mob.species)
        || super::kinds::abstract_horse::with_horse(mob, |horse| {
            horse.eating || horse.is_standing()
        })
        .unwrap_or(false);
    let body = &mut mob.mob.body;
    if body.no_jump_delay > 0 {
        body.no_jump_delay -= 1;
    }
    // Official: a mob a player steers is simulated by that player's client
    // (`canSimulateMovement` and `isEffectiveAi` are false on the server).
    if steered {
        let drag = f64::from(0.98_f32);
        base.motion = Vec3::new(
            base.motion.x * drag,
            base.motion.y * drag,
            base.motion.z * drag,
        );
    }
    base.motion = travel::zero_small_motion(base.motion);
    travel::apply_input_decay(body);
    let no_ai = mob.mob.no_ai;
    if dying {
        body.jumping = false;
        body.xxa = 0.0;
        body.zza = 0.0;
    }
    let mut can_float = false;
    let mut ai = ai;
    if let Some(ai) = ai.as_deref_mut() {
        if !dying && !no_ai && !steered {
            server_ai_step(world, players, id, ai);
        }
        can_float = ai.navigation.can_float();
    }
    if mob_of(world.as_dyn(), id).is_none() {
        return;
    }
    jump(world, id, fluids, can_float, ai.as_deref_mut());
    // A steered mob's `travelRidden` asks for no AI flag.
    if steered {
        travel_ridden(world, players, id);
    } else if !no_ai {
        let _ = travel_mob(world, &mut *players, id, fluids, can_float);
        // CU: the sulfur cube's buoyancy (`travelInFluid`).
        super::kinds::sulfur_cube::buoyancy(world, id, fluids);
    }
    // The block effects pass: in 26.4 its fall step applies the landing's damage (in 26.3
    // the move did).
    inside::apply_recorded_effects(world, id);
    freezing(world, id);
    if mob_of(world.as_dyn(), id).is_none() {
        return;
    }
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut *players,
        id,
    };
    super::push::push_entities(&mut cx);
    // ES: `LivingEntity.aiStep`'s tail: a water-sensitive mob in water or rain takes 1 drown
    // damage.
    super::kinds::hurt_by_water(&mut cx);
    if cx.entity().is_none() {
        return;
    }
    // `Mob.aiStep`.
    if !cx.entity().is_some_and(|e| e.base.is_alive()) {
        return;
    }
    sunburn(&mut cx);
    if cx.entity().is_none() {
        return;
    }
    // M11c1 PG: the piglin's pickup reads and writes its brain.
    super::pickup::tick_with(&mut cx, ai);
    super::kinds::ai_step(&mut cx);
    if cx.entity().is_none() {
        return;
    }
    super::breeding::ai_step(&mut cx);
}

/// `Mob.serverAiStep` of the stored mob `id` with its detached `ai`.
pub fn server_ai_step(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    ai: &mut MobAi,
) {
    let Some((base, mob)) = mob_mut(world, id) else {
        return;
    };
    mob.mob.body.no_action_time = mob.mob.body.no_action_time.wrapping_add(1);
    // Paper: an unaware mob stops here (`spawner-nerfed-mobs-should-jump` is off).
    if !mob.mob.aware {
        return;
    }
    let tick_count = base.tick_count;
    let mut mob_cx = MobCtx {
        world: &mut *world,
        players,
        id,
    };
    let (goals, targets, brain, mut parts) = ai.split();
    parts.sensing.clear();
    // MR: a controlling rider's goals and brain steer its vehicle's navigation and move control
    // (its own navigation and move control still tick below, idle).
    crate::entity::ai::with_cx(&mut parts, &mut mob_cx, |cx| {
        tick_selectors(targets, goals, cx, tick_count, id);
    });
    flush_pending(parts.navigation, &mut mob_cx);
    if mob_cx.entity().is_none() {
        return;
    }
    parts.navigation.tick(&mut mob_cx, parts.moves);
    crate::entity::ai::with_cx(&mut parts, &mut mob_cx, |cx| {
        super::kinds::custom_server_ai_step(cx, brain);
    });
    flush_pending(parts.navigation, &mut mob_cx);
    if mob_cx.entity().is_none() {
        return;
    }
    // The species' own move control (ES: the slime's `CubeMobMoveControl`; FI: the fish's)
    // replaces the default one.
    let nav_before = parts.navigation.is_done();
    // M11c1 GS: `GuardianMoveControl` eases the look control too.
    let guardian = mob_cx
        .entity()
        .is_some_and(|e| matches!(&e.kind, EntityKind::Mob(m) if super::kinds::guardian::is_guardian(&m.species)));
    if guardian {
        super::kinds::guardian::move_control(&mut mob_cx, parts.moves, parts.look, nav_before);
    } else if !super::kinds::move_control_tick(&mut mob_cx, parts.moves, parts.jump, nav_before) {
        parts
            .moves
            .tick(&mut mob_cx, &mut *parts.navigation, &mut *parts.jump);
    }
    let nav_done = parts.navigation.is_done();
    // M11c1 GS: `ShulkerLookControl`; MR: `CamelLookControl` does nothing while a passenger
    // controls the camel. 26.4: no look control at all after a command turned the mob.
    let look_off = mob_cx
        .entity()
        .is_some_and(|e| matches!(&e.kind, EntityKind::Mob(m) if m.mob.body.override_look_control));
    let shulker = mob_cx.entity().is_some_and(
        |e| matches!(&e.kind, EntityKind::Mob(m) if super::kinds::shulker::is_shulker(&m.species)),
    );
    if look_off {
    } else if shulker {
        super::kinds::shulker::look_tick(&mut mob_cx, parts.look);
    } else if !super::kinds::happy_ghast::look_tick(&mut mob_cx, parts.look, nav_done)
        && !super::kinds::phantom::is_phantom(&mob_cx.mob().species)
        && !super::kinds::camel::look_control_frozen(mob_cx.world.as_dyn(), id)
        && !super::kinds::creaking::look_frozen(mob_cx.mob())
    {
        parts.look.tick(&mut mob_cx, nav_done);
    }

    if !super::kinds::jump_control_tick(&mut mob_cx, &mut *parts.jump) {
        parts.jump.tick(&mut mob_cx);
    }
}

/// The jump part of `aiStep` (vanilla's branch order): a jumping mob in deep water or lava
/// swims up (`jumpInLiquid`), else jumps from the ground once its delay is over (with
/// Paper's `entity.jump` hook: a cancel clears `jumping`); a mob that does not jump has no
/// delay.
fn jump(
    world: &mut dyn BlockWorld,
    id: i32,
    fluids: FluidHeights,
    can_float: bool,
    ai: Option<&mut MobAi>,
) {
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let body = mob.mob.body;
    if !body.jumping {
        if let Some((_, mob)) = mob_mut(world, id) {
            mob.mob.body.no_jump_delay = 0;
        }
        return;
    }
    let on_ground = base.on_ground;
    let height = if fluids.in_lava {
        fluids.lava
    } else {
        fluids.water
    };
    let threshold = fluid_jump_threshold(world.as_dyn(), id);
    let in_water_with_height = fluids.in_water && height > 0.0;
    let motion = base.motion;
    if in_water_with_height && !(on_ground && height <= threshold) {
        set_motion(world, id, travel::jump_in_liquid(motion, can_float));
        return;
    }
    if fluids.in_lava && !(on_ground && fluids.lava <= threshold) {
        // CU: `MagmaCube.jumpInLiquid` sets the motion in lava.
        let moved = match magma_size(world.as_dyn(), id) {
            Some(size) => Vec3::new(
                motion.x,
                super::kinds::magma_cube::lava_swim_speed(size),
                motion.z,
            ),
            None => travel::jump_in_liquid(motion, can_float),
        };
        set_motion(world, id, moved);
        return;
    }
    if !((on_ground || (in_water_with_height && height <= threshold)) && body.no_jump_delay == 0) {
        return;
    }
    let decision = {
        let context = world.context_ref();
        context
            .hooks
            .ask(|hooks| hooks.entity_jump(context.hook_scope(), &EntityJump { entity: id }))
    };
    if matches!(decision, Decision::Cancel) {
        if let Some((_, mob)) = mob_mut(world, id) {
            mob.mob.body.jumping = false;
        }
        return;
    }
    jump_from_ground(world, id, ai);
    if let Some((_, mob)) = mob_mut(world, id) {
        mob.mob.body.no_jump_delay = 10;
    }
}

/// `jumpFromGround`: Y becomes at least the jump power (`jump_strength` × the block jump
/// factor + jump boost), a sprint adds 0.2 forward; the motion needs a sync.
pub(crate) fn jump_from_ground(world: &mut dyn BlockWorld, id: i32, ai: Option<&mut MobAi>) {
    // ES: the slime's own `jumpFromGround`.
    if super::kinds::slime::jump_from_ground(world, id) {
        return;
    }
    // M11d: a kind's own jump (the rabbit's hop power).
    if super::kinds::jump_from_ground(world, id, ai) {
        return;
    }
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let factor = travel::block_jump_factor(world.as_dyn(), base.pos, &base.bounding_box());
    let power = travel::jump_power(
        mob.living.attributes.value("minecraft:jump_strength"),
        factor,
        effect_amplifier(&mob.living, "minecraft:jump_boost"),
    );
    if power <= 1.0e-5 {
        return;
    }
    let motion = travel::jump_from_ground(base.motion, power, base.yaw, is_sprinting(base));
    if let Some((base, _)) = mob_mut(world, id) {
        base.motion = motion;
        base.needs_sync = true;
    }
}

fn set_motion(world: &mut dyn BlockWorld, id: i32, motion: Vec3) {
    if let Some((base, _)) = mob_mut(world, id) {
        base.motion = motion;
    }
}

/// Sprinting: bit 3 of the shared flags.
fn is_sprinting(base: &crate::entity::EntityBase) -> bool {
    crate::entity::data::index(base.type_id, "DATA_SHARED_FLAGS_ID")
        .and_then(|index| base.data.get(index))
        .is_some_and(|value| matches!(value, DataValue::Byte(flags) if flags & 8 != 0))
}

/// The size of the stored mob `id` when it is a magma cube.
fn magma_size(world: &dyn BlockWorld, id: i32) -> Option<i32> {
    match &mob_of(world, id)?.1.species {
        super::species::Species::MagmaCube(data) => Some(data.cube.size),
        _ => None,
    }
}

/// `getFluidJumpThreshold`: 0.4, or 0 when the eyes (a baby's included) are lower than 0.4; a
/// sulfur cube's is a fifth of its height (CU).
fn fluid_jump_threshold(world: &dyn BlockWorld, id: i32) -> f64 {
    let Some((base, mob)) = mob_of(world, id) else {
        return travel::FLUID_JUMP_THRESHOLD;
    };
    if matches!(mob.species, super::species::Species::SulfurCube(_)) {
        return f64::from(base.height) * 0.2;
    }
    let (_, _, eye) = super::scaled_dimensions(
        base.type_id,
        &mob.species,
        mob.is_baby(),
        super::scale_of(mob),
    );
    if eye < 0.4 {
        0.0
    } else {
        travel::FLUID_JUMP_THRESHOLD
    }
}

/// `LivingEntity.travelRidden` as the server runs it for the mob a player steers: slow
/// falling or levitation reset the fall distance; while the mob lives, the kind's
/// `tickRidden` and no motion. The server does not travel it: the rider's vehicle moves
/// place it.
fn travel_ridden(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(rider) = crate::entity::riding::controlling_player(world.as_dyn(), &*players, id)
    else {
        return;
    };
    let Some((base, mob)) = mob_mut(world, id) else {
        return;
    };
    if has_effect(&mob.living, "minecraft:slow_falling")
        || has_effect(&mob.living, "minecraft:levitation")
    {
        base.fall_distance = 0.0;
    }
    if mob.living.is_dead_or_dying() {
        return;
    }
    super::kinds::tick_ridden(
        &mut MobCtx {
            world: &mut *world,
            players,
            id,
        },
        rider,
    );
    if let Some((base, _)) = mob_mut(world, id) {
        base.motion = Vec3::default();
    }
}

/// The travel of `aiStep` for a mob with AI: slow falling or levitation reset the fall
/// distance, then TR's travel with the mob's drive
/// the riding hooks when one controls it); returns the landing with a fall of the 26.3 move
/// (26.4 runs it from the block effects pass).
#[allow(
    clippy::too_many_lines,
    reason = "the travel's whole pipeline in vanilla order"
)]
fn travel_mob(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    fluids: FluidHeights,
    can_float: bool,
) -> Option<Landing> {
    let threshold = fluid_jump_threshold(world.as_dyn(), id);
    // M11c1 MR: `Camel.travel`: on the ground while it refuses to move, only the vertical
    // motion and input are kept.
    let game_time = world.game_time();
    let refuse = mob_of(world.as_dyn(), id).is_some_and(|(base, mob)| {
        super::kinds::camel::refuse_travel(mob, base.on_ground, game_time)
    });
    if refuse && let Some((base, _)) = mob_mut(world, id) {
        base.motion = Vec3::new(0.0, base.motion.y, 0.0);
    }
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let body = mob.mob.body;
    let own_travel = super::kinds::overrides_travel(mob);
    let reset_fall = has_effect(&mob.living, "minecraft:slow_falling")
        || has_effect(&mob.living, "minecraft:levitation");
    // The 26.4 climb rule's extra facts are read only in 26.4.
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    let drive = Drive {
        xxa: if refuse { 0.0 } else { body.xxa },
        yya: body.yya,
        zza: if refuse { 0.0 } else { body.zza },
        speed: body.speed,
        jumping: body.jumping,
        can_float,
        swimming: in_26_4 && super::kinds::drowned::swims(world.as_dyn(), id),
        mob_ridden: in_26_4
            && crate::entity::mount::controlling_passenger(world.as_dyn(), id).is_some(),
    };
    let mut input = TravelInput::for_mob(entity, fluids, drive);
    input.fluid_jump_threshold = threshold;
    // FI: a fish's own `travelInWater`; the tadpole inherits it (`AbstractFish`).
    if super::kinds::fish::travels_like_fish(&mob.species) {
        input.fish_swim = Some(mob.mob.target.is_some());
    }
    // ZF: the drowned's own `travelInWater` under water while it wants to swim (the fish's
    // swim with a target: 0.01 of the input, the move, ×0.9).
    if matches!(mob.species, super::species::Species::Drowned(_))
        && super::kinds::drowned::swims(world.as_dyn(), id)
    {
        input.fish_swim = Some(true);
    }
    // M11c1 GS: a guardian's own `travelInWater`.
    input.guardian_swim = super::kinds::guardian::travel_swim(world.as_dyn(), id, mob);
    // M11d TT: a turtle's own `travelInWater`.
    if matches!(mob.species, super::species::Species::Turtle(_)) {
        input.turtle_swim = Some(super::kinds::turtle::sinks_while_swimming(
            mob,
            entity.base.pos,
        ));
    }
    // M11d PX: a frog's own `travelInWater`.
    if matches!(mob.species, super::species::Species::Frog(_)) {
        input.frog_swim = true;
    }
    // M11d NT: a nautilus's own `travelInWater`.
    if mob.species.nautilus_base().is_some() {
        input.nautilus_swim = true;
    }
    // M11d DM: a dolphin's own `travelInWater` (it sinks without a target).
    if matches!(mob.species, super::species::Species::Dolphin(_)) {
        input.dolphin_swim = Some(mob.mob.target.is_some());
    }
    // M11c1 NF: `shouldTravelInFluid` is false for a strider that can stand on the lava it is in.
    if super::kinds::strider::stands_on_lava_here(world.as_dyn(), id) {
        input.fluids.in_lava = false;
    }
    input.sprinting = is_sprinting(&entity.base);
    if reset_fall && let Some((base, _)) = mob_mut(world, id) {
        base.fall_distance = 0.0;
    }
    // The squids' own `travel` (AQ): a move by the motion alone.
    if own_travel {
        super::kinds::travel(world, players, id)
    } else {
        let outcome = travel::travel_stored(world, id, &input)?;
        outcome.landing
    }
}

/// The `causeFallDamage` class of a stored entity: the override its Java class has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FallClass {
    /// `FallingBlockEntity`: its own rule, no passenger pass.
    FallingBlock,
    /// `AbstractHorse` (the camel family too): own hurt, then the passengers.
    AbstractHorse,
    /// `Llama` (the trader llama too): only from 6 blocks, own hurt then the passengers.
    Llama,
    /// `Creeper`: the living fall, then the swell.
    Creeper,
    /// `Breeze`: the land sound, then the living fall.
    Breeze,
    /// `MinecartTNT`: the explosion from 3 blocks, then the plain entity rule.
    MinecartTnt,
    /// `LivingEntity`: the passengers, then the own damage.
    Living,
    /// `Entity` (a boat, minecart, item): the passengers only.
    Plain,
}

/// The class of the stored `id` and whether its type is `#fall_damage_immune`.
fn fall_class(world: &dyn BlockWorld, id: i32) -> Option<(FallClass, bool)> {
    let entity = world.context_ref().entities.get(id)?;
    let immune = type_tagged(entity.base.type_id, "minecraft:fall_damage_immune");
    let class = match &entity.kind {
        EntityKind::FallingBlock(_) => FallClass::FallingBlock,
        EntityKind::Vehicle(vehicle)
            if matches!(
                vehicle.kind,
                crate::entity::vehicle::VehicleKind::Minecart(
                    crate::entity::vehicle::MinecartKind::Tnt
                )
            ) =>
        {
            FallClass::MinecartTnt
        }
        EntityKind::Mob(mob) => match &mob.species {
            super::species::Species::Horse(_)
            | super::species::Species::Donkey(_)
            | super::species::Species::Mule(_)
            | super::species::Species::SkeletonHorse(_)
            | super::species::Species::ZombieHorse(_)
            | super::species::Species::Camel(_)
            | super::species::Species::CamelHusk(_) => FallClass::AbstractHorse,
            super::species::Species::Llama(_) | super::species::Species::TraderLlama(_) => {
                FallClass::Llama
            }
            super::species::Species::Creeper(_) => FallClass::Creeper,
            super::species::Species::Breeze(_) => FallClass::Breeze,
            _ => FallClass::Living,
        },
        _ => FallClass::Plain,
    };
    Some((class, immune))
}

/// `Entity.causeFallDamage(fallDistance, damageModifier, source)` of the stored `id`: the
/// class's override, its own damage and the fall passed on to every passenger by that
/// passenger's own rule. Runs inside `Block.fallOn` (the fall step), before the ground event.
pub fn cause_fall_damage(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) {
    // A `fallOn` that called nothing (sneaking on slime, powder snow) never reaches
    // the entity's `causeFallDamage`: no hurt and nothing passed to passengers.
    if !fall.called {
        return;
    }
    let Some((class, immune)) = fall_class(world, id) else {
        return;
    };
    match class {
        FallClass::FallingBlock => {
            crate::entity::falling_block::cause_fall_damage(world, id, fall.distance);
        }
        FallClass::AbstractHorse => abstract_horse_fall(world, id, fall),
        FallClass::Llama => llama_fall(world, id, fall),
        FallClass::Breeze => {
            super::kinds::breeze::on_fall(
                &mut MobCtx {
                    world,
                    players: &mut NoPlayers,
                    id,
                },
                fall.distance,
            );
            living_fall(world, id, fall, immune);
        }
        FallClass::Creeper => {
            living_fall(world, id, fall, immune);
            super::kinds::creeper::on_fall(
                &mut MobCtx {
                    world,
                    players: &mut NoPlayers,
                    id,
                },
                fall.distance,
            );
        }
        FallClass::MinecartTnt => minecart_tnt_fall(world, id, fall, immune),
        FallClass::Living => living_fall(world, id, fall, immune),
        FallClass::Plain => {
            if !immune {
                fall_to_passengers(world, id, fall);
            }
        }
    }
}

/// `AbstractHorse.causeFallDamage`: the land sound above one block, then the own hurt, and
/// only with damage above 0 the passengers (after the own hurt) and the block fall sound.
fn abstract_horse_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) {
    if fall.distance > 1.0 {
        let baby = mob_of(world.as_dyn(), id).is_some_and(|(_, mob)| mob.is_baby());
        let name = if baby {
            "minecraft:entity.baby_horse.land"
        } else {
            "minecraft:entity.horse.land"
        };
        if let Some(sound) = super::sounds::sound_id(name) {
            MobCtx {
                world,
                players: &mut NoPlayers,
                id,
            }
            .sound(sound, 0.4, 1.0);
        }
    }
    let damage = fall_damage_amount(world.as_dyn(), id, fall);
    if damage <= 0 {
        return;
    }
    hurt_by_fall(world, id, fall, damage);
    // `propagateFallToPassengers` reads the current passengers after the own hurt.
    fall_to_passengers(world, id, fall);
    block_fall_sound(world, id);
}

/// `Llama.causeFallDamage`: nothing at all without damage; from 6 blocks the own hurt and
/// then the passengers; the block fall sound whenever damage was asked.
fn llama_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) {
    let damage = fall_damage_amount(world.as_dyn(), id, fall);
    if damage <= 0 {
        return;
    }
    if fall.distance >= 6.0 {
        hurt_by_fall(world, id, fall, damage);
        // `propagateFallToPassengers` reads the current passengers after the own hurt.
        fall_to_passengers(world, id, fall);
    }
    block_fall_sound(world, id);
}

/// `MinecartTNT.causeFallDamage`: the explosion from 3 blocks, then `Entity`'s rule. The
/// explosion discards the cart (`setRemoved` makes every passenger stop riding it), so the
/// passengers are read after it: a removed cart passes no fall on, one that stays (TNT
/// explosions off, not primed) does.
fn minecart_tnt_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
    immune: bool,
) {
    if fall.distance >= 3.0 {
        let ignition = match &world.context_ref().entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Vehicle(vehicle)) => vehicle
                .minecart()
                .and_then(|cart| cart.ignition_source.clone()),
            _ => None,
        };
        let power = fall.distance / 10.0;
        crate::entity::vehicle::tnt_minecart::explode_with(
            world,
            id,
            ignition.as_ref(),
            power * power,
        );
    }
    if world.context_ref().entities.get(id).is_some() && !immune {
        fall_to_passengers(world, id, fall);
    }
}

/// `LivingEntity.causeFallDamage` without the player's parts: the passengers' own rules
/// first (`super.causeFallDamage`), then the own hurt; only a hurt that went through plays
/// its fall sound and the block fall sound after it (the order Paper sends).
fn living_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
    immune: bool,
) {
    if !immune {
        fall_to_passengers(world, id, fall);
    }
    let damage = fall_damage_amount(world.as_dyn(), id, fall);
    if damage <= 0 {
        return;
    }
    if !hurt_by_fall(world, id, fall, damage) {
        return;
    }
    if let Some((_, mob)) = mob_of(world.as_dyn(), id) {
        let sound = super::sounds::fall_sound(mob, damage);
        if let Some(sound) = super::sounds::sound_id(sound) {
            MobCtx {
                world,
                players: &mut NoPlayers,
                id,
            }
            .sound(sound, 1.0, 1.0);
        }
    }
    block_fall_sound(world, id);
}

/// `LivingEntity.calculateFallDamage` of the stored `id`: 0 for `#fall_damage_immune` types
/// (design D10), else the fall over the safe distance through the attributes.
fn fall_damage_amount(
    world: &dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) -> i32 {
    let Some((base, mob)) = mob_of(world, id) else {
        return 0;
    };
    if type_tagged(base.type_id, "minecraft:fall_damage_immune") {
        return 0;
    }
    let attributes = &mob.living.attributes;
    crate::living::tick::fall_damage(
        fall,
        attributes.value("minecraft:safe_fall_distance"),
        attributes.value("minecraft:fall_damage_multiplier"),
    )
}

/// The own hurt of a landing (`hurt` of the calculated damage).
fn hurt_by_fall(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
    damage: i32,
) -> bool {
    #[allow(clippy::cast_precision_loss, reason = "small damage values")]
    hurt_self(world, id, fall.kind, damage as f32)
}

/// What landing on `state` sounds like: the event, the volume and the pitch. `None` for air
/// and for a block without physics or, in 26.4, without a fall event.
fn landing_sound(state: u16) -> Option<(u32, f32, f32)> {
    if plank_data::blocks::is_air(state) {
        return None;
    }
    let kind = plank_data::physics::state(state)?.sound_type();
    Some((kind.fall_event()?, kind.volume * 0.5, kind.pitch * 0.75))
}

/// `LivingEntity.playBlockFallSound`: the block 0.2 below the entity, its fall sound at half
/// volume and three-quarter pitch.
fn block_fall_sound(world: &mut dyn BlockWorld, id: i32) {
    let Some(feet) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let under = world.state(containing(feet.x, feet.y - 0.2, feet.z));
    if let Some((sound, volume, pitch)) = landing_sound(under) {
        let mut mob = MobCtx {
            world,
            players: &mut NoPlayers,
            id,
        };
        mob.sound(sound, volume, pitch);
    }
}

/// `Entity.propagateFallToPassengers`: every current passenger by its own `causeFallDamage`.
fn fall_to_passengers(
    world: &mut dyn BlockWorld,
    id: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) {
    let riders = world
        .context_ref()
        .entities
        .get(id)
        .map_or_else(Vec::new, |e| e.base.passenger_ids.clone());
    for rider in riders {
        fall_to_passenger(world, rider, fall);
    }
}

/// One passenger's own `causeFallDamage`: a player through its event (the game's player
/// fall rule), a stored entity through [`cause_fall_damage`].
fn fall_to_passenger(
    world: &mut dyn BlockWorld,
    rider: i32,
    fall: &crate::entity::physics::movement::FallDamage,
) {
    if world.players().iter().any(|p| p.entity_id == rider) {
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::PlayerFall {
                target: rider,
                fall: fall.clone(),
            });
    } else {
        cause_fall_damage(world, rider, fall);
    }
}

/// The freezing part of `aiStep`: out of powder snow (or unable to freeze) the frozen ticks
/// fall by 2; a fully frozen mob that can freeze takes 1 `freeze` damage every 40 ticks.
pub(crate) fn freezing(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, mob)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let in_powder_snow = base.in_powder_snow;
    let can_freeze = can_freeze(
        base.type_id,
        mob,
        on_fire(base.type_id, base.remaining_fire_ticks),
    );
    let has_freezing = has_effect(&mob.living, "minecraft:freezing");
    let tick_count = base.tick_count;
    let Some((base, _)) = mob_mut(world, id) else {
        return;
    };
    if !can_freeze || (!in_powder_snow && !has_freezing) {
        let frozen = (base.ticks_frozen - 2).max(0);
        if frozen != base.ticks_frozen {
            base.ticks_frozen = frozen;
            if let Some(index) = crate::entity::data::index(base.type_id, "DATA_TICKS_FROZEN") {
                base.data.set(index, DataValue::Int(frozen));
            }
        }
    }
    frost(world, id);
    let Some((base, _)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    if tick_count % 40 == 0 && base.ticks_frozen >= TICKS_REQUIRED_TO_FREEZE && can_freeze {
        // The freezing effect hurts for half again as much (26.4's FreezingMobEffect).
        let amount = if has_freezing { 1.5 } else { 1.0 };
        hurt_self(world, id, "minecraft:freeze", amount);
    }
}

/// `removeFrost` then `tryAddFrost`: the powder snow slowdown leaves the movement speed (whose
/// instance this creates, dirty, the first time: a fresh mob's first update syncs it, as X0
/// saw), then comes back as `-0.05 × percentFrozen` while frozen above a non-air block (the
/// legacy on-position `y - 0.2`; the supporting-block refinement is a gap).
fn frost(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = mob_of(world.as_dyn(), id) else {
        return;
    };
    let frozen = base.ticks_frozen;
    let on = containing(base.pos.x, base.pos.y - 0.2, base.pos.z);
    let on_air = plank_data::blocks::is_air(world.state(on));
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    let attributes = &mut mob.living.attributes;
    attributes.touch(MOVEMENT_SPEED);
    attributes.remove_modifier(MOVEMENT_SPEED, POWDER_SNOW_SLOW);
    // 26.4 `updateFrozenEffectMovementSpeedPenalty` needs no supporting block; 26.3's
    // `tryAddFrost` only above a non-air block.
    let needs_support = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    if (!on_air || !needs_support) && frozen > 0 {
        #[allow(clippy::cast_precision_loss, reason = "vanilla's float division")]
        let percent = frozen.min(TICKS_REQUIRED_TO_FREEZE) as f32 / TICKS_REQUIRED_TO_FREEZE as f32;
        let modifier = crate::attribute::AttributeModifier::new(
            POWDER_SNOW_SLOW,
            f64::from(-0.05 * percent),
            crate::attribute::Operation::AddValue,
        );
        attributes.add_modifier(MOVEMENT_SPEED, modifier, false);
    }
}

/// `MOVEMENT_SPEED`.
const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
/// `SPEED_MODIFIER_POWDER_SNOW_ID`.
const POWDER_SNOW_SLOW: &str = "minecraft:powder_snow";

/// `canFreeze` of a mob of type `type_id`: never for a skeleton (`Skeleton.canFreeze`, it
/// turns into a stray instead), else not of `#freeze_immune_entity_types` and wearing nothing
/// of `#freeze_immune_wearables`.
pub fn can_freeze(type_id: i32, mob: &super::Mob, on_fire: bool) -> bool {
    // `Entity.canFreeze` refuses an entity on fire (26.4 only; 26.3 had no such rule).
    if on_fire && plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        return false;
    }
    let immune = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        type_tagged(type_id, "minecraft:immune_to_freezing")
    } else {
        matches!(mob.species, super::species::Species::Skeleton(_))
            || type_tagged(type_id, "minecraft:freeze_immune_entity_types")
    };
    !immune && !freeze_immune_wearer(mob)
}

/// `isOnFire`: burning and not fire immune (the base value, not the living mirror).
pub fn on_fire(type_id: i32, remaining_fire_ticks: i32) -> bool {
    remaining_fire_ticks > 0
        && !crate::entity::types::info(type_id).is_some_and(|info| info.fire_immune)
}

/// Wears an item of `#minecraft:freeze_immune_wearables` (leather armour) in an armour slot,
/// an animal's body slot included (`EquipmentSlotGroup.ARMOR`); one piece is enough.
pub(crate) fn freeze_immune_wearer(mob: &super::Mob) -> bool {
    let Some(tag) =
        plank_data::tags::static_tag("minecraft:item", "minecraft:freeze_immune_wearables")
    else {
        return false;
    };
    [
        EquipmentSlot::Head,
        EquipmentSlot::Chest,
        EquipmentSlot::Legs,
        EquipmentSlot::Feet,
        EquipmentSlot::Body,
    ]
    .iter()
    .map(|slot| mob.mob.equipment.get(*slot))
    .any(|stack| !stack.is_empty() && tag.contains(u32::from(stack.item().raw())))
}

// =============================================================================================
// Sunburn (design D10)
// =============================================================================================

/// `Mob.burnUndead` for the mob in `cx` (design D10): a type of `#minecraft:burn_in_daylight`
/// (Paper: whose `ShouldBurnInDay` is set) burns on a sun-burn tick. A damageable piece in
/// the slot that protects ([`sun_protection_slot`]) takes `nextInt(2)` damage instead; an
/// empty slot sets it on fire for 8 seconds through the `entity.combust` hook.
pub fn sunburn(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    if !type_tagged(type_id, "minecraft:burn_in_daylight") || !should_burn_in_day(cx.mob()) {
        return;
    }
    if !cx.is_alive() || !is_sun_burn_tick(cx) {
        return;
    }
    let slot = sun_protection_slot(cx.mob());
    let worn = cx.mob().mob.equipment.get(slot).clone();
    if !worn.is_empty() {
        if crate::inventory::durability::is_damageable(&worn) {
            let amount = cx.e().next_int(2);
            let mut stack = worn;
            let result = crate::inventory::durability::hurt_and_break(
                &mut stack,
                amount,
                false,
                &mut EntityRandom(cx.e()),
            );
            cx.mob_mut().mob.equipment.set(slot, stack);
            if result == crate::inventory::durability::Durability::Broke {
                cx.entity_event(crate::living::damage::break_event(slot));
            }
        }
        return;
    }
    let decision = {
        let context = cx.world.context_ref();
        context.hooks.ask(|hooks| {
            let event = EntityCombust {
                entity: EntityRef::Stored(cx.id),
                combuster: None,
                seconds: 8.0,
            };
            hooks.entity_combust(context.hook_scope(), &event)
        })
    };
    let seconds = match decision {
        Decision::Cancel => return,
        Decision::Modify(seconds) => seconds,
        Decision::Allow => 8.0,
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of the fire ticks"
    )]
    let ticks = (seconds * 20.0).floor() as i32;
    let base = cx.base_mut();
    if base.remaining_fire_ticks < ticks {
        base.remaining_fire_ticks = ticks;
    }
}

/// `sunProtectionSlot`: the body for the zombie horse and the zombie nautilus, the head for
/// every other mob.
fn sun_protection_slot(mob: &super::Mob) -> EquipmentSlot {
    match mob.species {
        super::species::Species::ZombieHorse(_) | super::species::Species::ZombieNautilus(_) => {
            EquipmentSlot::Body
        }
        _ => EquipmentSlot::Head,
    }
}

/// Paper's `ShouldBurnInDay` (zombies and skeletons; other types always).
fn should_burn_in_day(mob: &super::Mob) -> bool {
    if let Some(zombie) = mob.species.zombie() {
        return zombie.should_burn_in_day;
    }
    // M11c1 PH: the phantom's Paper flag.
    if let Some(phantom) = super::kinds::phantom::data(&mob.species) {
        return phantom.should_burn_in_day;
    }
    mob.species
        .skeleton()
        .is_none_or(|data| data.should_burn_in_day)
}

/// `isSunBurnTick`: `gameplay/monsters_burn` holds, the light value at the eyes exceeds 0.5
/// and then `nextFloat × 30 < (light − 0.4) × 2`, the mob is not in water, rain or powder
/// snow, and the eye block sees the sky.
fn is_sun_burn_tick(cx: &mut MobCtx<'_>) -> bool {
    let environment = cx.environment();
    if !environment.monsters_burn {
        return false;
    }
    let base = cx.base();
    let pos = base.pos;
    let top = base.bounding_box()[4];
    let in_water = base.physics.in_water;
    let eye = cx.eye_pos();
    let eye_block = containing(pos.x, eye.y, pos.z);
    let feet = base.block_pos();
    let world = cx.world.as_dyn();
    let light = if world.is_loaded(feet) {
        crate::environment::attributes::light_level_dependent_magic_value(
            crate::world::light::max_local_raw_brightness(world, eye_block),
            crate::environment::attributes::ambient_light(environment.dimension),
        )
    } else {
        0.0
    };
    let in_rain = crate::world::weather::is_raining_at(world, feet)
        || crate::world::weather::is_raining_at(world, containing(pos.x, top, pos.z));
    let in_powder_snow = base.in_powder_snow || base.was_in_powder_snow;
    let sees_sky = crate::world::light::sky_light(world, eye_block) >= 15;
    light > 0.5
        && cx.e().next_float() * 30.0 < (light - 0.4) * 2.0
        && !(in_water || in_rain || in_powder_snow)
        && sees_sky
}

// =============================================================================================
// The inactive tick (design D12)
// =============================================================================================

/// Paper's inactive tick of the mob `id` (design D12); see the module documentation. Paper's
/// order: `noActionTime`, then (aware only) `Mob.inactiveTick`'s selectors, then
/// `AgeableMob.inactiveTick`'s age step (an alive baby that can age up, so not age-locked,
/// or an adult on cooldown; unaware mobs age too).
pub fn inactive_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if mob_of(world.as_dyn(), id)
        .is_some_and(|(_, mob)| matches!(mob.species, Species::Villager(_)))
    {
        inactive_villager_step(world, players, id);
    }
    let Some((_, mob)) = mob_mut(world, id) else {
        return;
    };
    mob.mob.body.no_action_time = mob.mob.body.no_action_time.wrapping_add(1);
    let aware = mob.mob.aware;
    if aware {
        let Some(mut ai) = detach(world, id) else {
            return;
        };
        if let Some(ai) = ai.as_deref_mut() {
            let mut mob_cx = MobCtx {
                world: &mut *world,
                players: &mut *players,
                id,
            };
            let (goals, targets, _, mut parts) = ai.split();
            crate::entity::ai::with_cx(&mut parts, &mut mob_cx, |cx| {
                inactive_tick_selectors(goals, targets, cx);
            });
        }
        reattach(world, players, id, ai);
    }
    if mob_of(world.as_dyn(), id).is_none() {
        return;
    }
    let mut cx = MobCtx {
        world: &mut *world,
        players,
        id,
    };
    super::breeding::age_step(&mut cx);
}

/// What Paper's `Villager.inactiveTick` adds before the common inactive tick
/// (`tick-inactive-villagers`, on by default): the unhappy counter, `customServerAiStep`
/// with the brain (not for an unaware or `NoAI` villager), the gossip decay. The navigation
/// and the move, look and jump controls do not run: the villager walks only in its active
/// ticks.
fn inactive_villager_step(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut *players,
        id,
    };
    villager::count_down_unhappy(&mut cx);
    let mob = cx.mob();
    if mob.mob.aware && !mob.mob.no_ai {
        let Some(mut ai) = detach(world, id) else {
            return;
        };
        if let Some(ai) = ai.as_deref_mut() {
            let mut mob_cx = MobCtx {
                world: &mut *world,
                players: &mut *players,
                id,
            };
            let (_, _, brain, mut parts) = ai.split();
            crate::entity::ai::with_cx(&mut parts, &mut mob_cx, |cx| {
                villager::custom_server_ai_step(cx, brain);
            });
            flush_pending(parts.navigation, &mut mob_cx);
        }
        reattach(world, players, id, ai);
    }
    if mob_of(world.as_dyn(), id).is_none() {
        return;
    }
    let mut cx = MobCtx { world, players, id };
    villager::decay_gossip_and_sync(&mut cx);
}

#[cfg(test)]
mod tests;
