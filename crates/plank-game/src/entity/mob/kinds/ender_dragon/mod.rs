//! `minecraft:ender_dragon` (M11c2 DE): the boss of the end, its eight child hitboxes, its
//! phase machine, its flight over the island graph, the crystal heal link, the boss bar and the
//! 200-tick death.
//!
//! **Attributes**: max health 200, camera distance 16 (the rest from the generated data).
//! The dragon is `noPhysics`: its own `aiStep` moves it directly (see [`movement`]).
//!
//! **Phases** ([`phases`]): holding pattern, strafe, landing approach, landing, takeoff,
//! sitting flaming/scanning/attacking, charging, dying and hover. The trace option `phase=`
//! sets one by name.
//!
//! **Damage** ([`before_hurt`], [`on_hurt`]): a hit on a part is routed by MP (head and neck
//! full, the rest a quarter plus one); a sitting dragon refuses arrows and wind charges
//! (igniting them) and, after 25% of its health taken from a player, takes off. The killing
//! blow keeps it at one health and starts the dying phase unless it is sitting.
//!
//! **Contact**: after the body and wings are placed and before the head and neck are, a
//! dragon that was not hurt recently pushes the living entities in its inflated wing boxes
//! away from its body centre (5 damage unless sitting or the victim was hurt by a mob in the
//! last two ticks) and hurts those in its inflated head and neck boxes for 10, each with a
//! `mob_attack` source and the post-attack effects (`EnderDragon.knockBack`, `hurt`).
//!
//! **Crystals** ([`movement`]'s `tend_beacon_link`): the nearest crystal within 32 blocks heals
//! one health every ten ticks; the crystal entity is M10's static one, the fight (DF) owns its
//! explosion and respawn.
//!
//! **Boss bar** (`boss_bar`): pink, progress overlay, boss music and world fog on, no
//! darkened sky (confirmed against `EnderDragonFight`; the design's "purple" was wrong).
//!
//! **Death** ([`death`]): the 200-tick animation, the experience (12000 on the first kill,
//! 500 later) in two parts (8% and 20%).
//!
//! Draws: `E` for the crystal search, the phases' own draws, the wall breaks and the death
//! particles; the ambient roll is the shared mob tick's.

pub mod boss;
pub mod death;
pub mod flight;
pub mod movement;
pub mod parts;
pub mod phases;
pub mod record;

#[cfg(test)]
mod tests;

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::{Mob, MobCtx, player_facts};
use crate::entity::EntityRef;
use crate::entity::ai::targeting::can_be_seen_as_enemy;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::world::BlockWorld;

pub use record::{EnderDragonData, KEYS};

/// The dragon's entity type name.
pub const TYPE: &str = "minecraft:ender_dragon";

/// The constructor's draws from `E` after the goals: none (the dragon's parts take entity ids,
/// not random numbers).
pub fn constructor_draws(ai: &mut MobAi, e: &mut crate::util::java_random::JavaRandom) {
    let _ = (ai, e);
}

/// `registerGoals`: the dragon has no goals; the phase machine is its AI.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = (ai, type_id);
}

/// The synched values the record decides: the phase id (`DATA_PHASE`, default hover).
pub fn sync_data(type_id: i32, data: &EnderDragonData, synched: &mut SynchedData) {
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_PHASE") {
        synched.set(
            slot,
            crate::entity::data::DataValue::Int(data.phases.current.id()),
        );
    }
}

/// `customServerAiStep`: nothing (no goals or brain).
pub fn custom_server_ai_step(
    cx: &mut AiCx<'_, '_>,
    brain: Option<&mut crate::entity::ai::brain::Brain>,
) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: keeps the motion the shared
/// small-motion cut would zero (the dragon's `aiStep` never cuts it).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let motion = cx.base().motion;
    let head_yaw = cx.mob().mob.body.head_yaw;
    if let Some(data) = record::of_mut(cx.world, cx.id) {
        data.stashed_motion = motion;
        data.stashed_head_yaw = head_yaw;
    }
}

/// The dragon's own `travel`: the whole `aiStep` body ([`movement::ai_step`]). The player
/// port rides along for the contact hurts and pushes.
pub fn travel(
    world: &mut dyn BlockWorld,
    players: &mut dyn crate::entity::players::PlayerPort,
    id: i32,
) -> Option<Landing> {
    movement::ai_step(world, players, id)
}

/// The dragon replaces `LivingEntity.travel`.
pub fn overrides_travel(mob: &Mob) -> bool {
    matches!(mob.species, super::super::species::Species::EnderDragon(_))
}

/// The species part of `aiStep` after the travel: the shared look control ran where the
/// dragon's `aiStep` never calls it, so the head yaw of the start of the step is put back (the
/// body rotation control then does its own pull).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(head_yaw) = record::of_mut(cx.world, cx.id).map(|data| data.stashed_head_yaw) else {
        return;
    };
    cx.mob_mut().mob.body.head_yaw = head_yaw;
}

/// The species part of `tick` before the living tick: nothing (the dragon's whole step is its
/// travel).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick: nothing.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The dragon's `hurt` rules before the living pipeline: a sitting dragon refuses the
/// `#cannot_hurt_perching_ender_dragon` damage types (26.4) or arrow and player wind charge
/// hits (26.3), igniting the hit's direct entity for a second. `Some` answers the hurt without
/// the pipeline.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let phase = record::of(world, id).map(|data| data.phases.current);
    // `EnderDragon.hurt`: a dying dragon takes nothing.
    if phase == Some(phases::DragonPhase::Dying) {
        return Some(HurtOutcome::default());
    }
    if perched_refuses(world, id, source) {
        if let Some(EntityRef::Stored(direct)) = source.direct {
            ignite(world, direct);
        }
        return Some(HurtOutcome::default());
    }
    // `EnderDragon.hurt` refuses less than 0.01 after the part's rule (a part far from an
    // explosion gets a tiny or negative amount).
    if amount < 0.01 {
        return Some(HurtOutcome::default());
    }
    // Only a player cause (or a damage type that always hurts ender dragons) really hurts it.
    let from_player = matches!(source.causing, Some(EntityRef::Player(_)));
    if !from_player && !source.is_tagged("minecraft:always_hurts_ender_dragons") {
        return Some(HurtOutcome::default());
    }
    remember_health_before(world, id);
    None
}

/// Whether the sitting dragon `id` refuses `source` and sets its direct entity alight
/// (`AbstractDragonSittingPhase.onHurt`).
fn perched_refuses(world: &dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    // The refusal belongs to the three sitting phases' class; the hover counts as sitting
    // without it.
    let perched = record::of(world, id).is_some_and(|data| {
        matches!(
            data.phases.current,
            phases::DragonPhase::SittingFlaming
                | phases::DragonPhase::SittingScanning
                | phases::DragonPhase::SittingAttacking
        )
    });
    if !perched {
        return false;
    }
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        // 26.4: a type of `#cannot_hurt_perching_ender_dragon`. The tag's types are all
        // projectile kinds (arrow, thrown, trident, wind charge), so the direct entity is a
        // stored one, never a player.
        return source.is_tagged("minecraft:cannot_hurt_perching_ender_dragon");
    }
    // 26.3: arrows and the player's wind charge only (the thrown trident is an
    // `AbstractArrow` too; the breeze's charge is an `AbstractWindCharge`, a sibling class of
    // `WindCharge`).
    let Some(EntityRef::Stored(projectile)) = source.direct else {
        return false;
    };
    world
        .context_ref()
        .entities
        .get(projectile)
        .is_some_and(|entity| {
            let crate::entity::EntityKind::Projectile(projectile) = &entity.kind else {
                return false;
            };
            match &projectile.kind {
                crate::entity::projectile::ProjectileKind::Arrow(_)
                | crate::entity::projectile::ProjectileKind::SpectralArrow(_)
                | crate::entity::projectile::ProjectileKind::Trident(_) => true,
                crate::entity::projectile::ProjectileKind::WindCharge(charge) => !charge.breeze,
                _ => false,
            }
        })
}

/// Whether the dragon `id` answers a part's hit with `source` as refused outright: fire, to
/// which it is immune (`Entity.isInvulnerableToBase`, asked by the part), any hit while it
/// dies, and what a sitting dragon refuses (`EnderDragon.hurt`).
pub fn refuses_hit(world: &dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    source.is_tagged("minecraft:is_fire")
        || record::of(world, id)
            .is_some_and(|data| data.phases.current == phases::DragonPhase::Dying)
        || perched_refuses(world, id, source)
}

/// `igniteForSeconds(1.0F)` of a stored entity, through Paper's combust event: the fire
/// ticks rise to `⌊seconds × 20⌋` at least (never fall) and freezing clears; a cancelled
/// event changes nothing.
fn ignite(world: &mut dyn BlockWorld, id: i32) {
    use crate::hooks::{Decision, EntityCombust};

    let event = EntityCombust {
        entity: EntityRef::Stored(id),
        combuster: None,
        seconds: 1.0,
    };
    let seconds = {
        let context = world.context_ref();
        let scope = context.hook_scope();
        match context
            .hooks
            .ask(|hooks| hooks.entity_combust(scope, &event))
        {
            Decision::Cancel => return,
            Decision::Modify(seconds) => seconds,
            Decision::Allow => 1.0,
        }
    };
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
    let ticks = (seconds * 20.0).floor() as i32;
    if let Some(entity) = world.context().entities.get_mut(id) {
        if entity.base.remaining_fire_ticks < ticks {
            entity.base.remaining_fire_ticks = ticks;
        }
        entity.base.ticks_frozen = 0;
    }
}

/// Keeps the health a hurt started from, for the sitting damage rule.
fn remember_health_before(world: &mut dyn BlockWorld, id: i32) {
    let health = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(mob)) => mob.living.health,
        _ => return,
    };
    if let Some(data) = record::of_mut(world, id) {
        data.health_before_hurt = Some(health);
    }
}

/// The species part of `hurtServer` after the living hurt: the sitting damage that forces a
/// takeoff once a quarter of the dragon's health is gone.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let (health, max) = {
        let mob = cx.mob();
        (mob.living.health, mob.living.max_health())
    };
    let from_player = matches!(source.causing, Some(EntityRef::Player(_)));
    let always = source.is_tagged("minecraft:always_hurts_ender_dragons");
    // The health this hurt started from is taken whether or not it counts, so a hit that
    // does not add to the sitting damage leaves nothing behind for the next one.
    let before = match record::of_mut(cx.world, cx.id) {
        Some(data) => {
            let before = data.health_before_hurt.take();
            if !data.phases.is_sitting() || !(from_player || always) {
                return;
            }
            before
        }
        None => return,
    };
    let Some(before) = before else {
        return;
    };
    let takeoff = match record::of_mut(cx.world, cx.id) {
        Some(data) => {
            data.sitting_damage_received += before - health;
            if data.sitting_damage_received > 0.25 * max {
                data.sitting_damage_received = 0.0;
                true
            } else {
                false
            }
        }
        None => return,
    };
    if takeoff {
        // The switch ends the flaming phase; its breath cloud goes with it.
        record::set_phase(cx.world, cx.id, phases::DragonPhase::Takeoff);
    }
}

/// `EnderDragon.knockback`'s override: a sitting dragon (the sitting phases and the hover)
/// refuses the knockback, so the hurt keeps its motion.
pub fn refuses_knockback(world: &dyn BlockWorld, id: i32) -> bool {
    record::of(world, id).is_some_and(|data| data.phases.is_sitting())
}

/// The species part of `hurtServer` after the death sequence: nothing.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `EnderDragon.onCrystalDestroyed`, called by the fight (DF) when a crystal is destroyed:
/// when it is the crystal the dragon heals from (`nearestCrystal`), its head takes 10
/// explosion damage, the crystal the direct entity and the player the cause; then the current
/// phase reacts (the holding pattern strafes at that player when it can attack them).
///
/// `player` is the one who destroyed the crystal. Without one, the nearest player to the
/// crystal counts (`getNearestPlayer(CRYSTAL_DESTROY_TARGETING, ...)`: one that can be seen
/// as an enemy, and none in a peaceful level; the 64 block range is not applied because the
/// call passes no targeter, so `TargetingConditions.test` skips its range check).
pub fn on_crystal_destroyed(
    world: &mut dyn BlockWorld,
    id: i32,
    crystal: i32,
    crystal_pos: Vec3,
    player: Option<i32>,
) {
    // `crystal.blockPosition()`: the nearest player is searched from the corner of the
    // crystal's block (`pos.getX()`, `getY()`, `getZ()`), not from its exact position. The
    // phase reaction gets the same block position; the holding pattern reads only the
    // player from it.
    let crystal_block = block_of(crystal_pos);
    let player = player.or_else(|| nearest_player(world, crystal_block));
    let healing = record::of(world, id).is_some_and(|data| data.nearest_crystal == Some(crystal));
    if healing && let Some(head) = parts::head_id(world, id) {
        // `damageSources().explosion(crystal, player)`: `player_explosion` when a player
        // is credited, plain `explosion` otherwise.
        let kind = if player.is_some() {
            "minecraft:player_explosion"
        } else {
            "minecraft:explosion"
        };
        let mut source = DamageSource::of(kind);
        source.direct = Some(EntityRef::Stored(crystal));
        source.causing = player.map(EntityRef::Player);
        // The crystal may be gone already: its position is the source's.
        source.position = Some(crystal_pos);
        crate::entity::mob::living::hurt_stored(world, head, &source, 10.0);
    }
    crystal_phase_reaction(world, id, player);
}

/// `BlockPos.containing` of a position (`crystal.blockPosition()`).
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        flight::mth_floor_double(pos.x),
        flight::mth_floor_double(pos.y),
        flight::mth_floor_double(pos.z),
    )
}

/// `level.getNearestPlayer(CRYSTAL_DESTROY_TARGETING, x, y, z)` for the crystal in block
/// `pos`: its corner as the search point.
fn nearest_player(world: &dyn BlockWorld, pos: BlockPos) -> Option<i32> {
    if world.context_ref().environment.difficulty == 0 {
        return None;
    }
    let at = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    world
        .players()
        .iter()
        .filter(|p| can_attack_player(&player_facts(p)))
        .min_by(|a, b| {
            a.feet
                .distance_squared(at)
                .total_cmp(&b.feet.distance_squared(at))
        })
        .map(|p| p.entity_id)
}

/// The phase part of `onCrystalDestroyed` (`DragonPhaseInstance.onCrystalDestroyed`).
fn crystal_phase_reaction(world: &mut dyn BlockWorld, id: i32, player: Option<i32>) {
    let Some(player) = player else {
        return;
    };
    let attackable = world
        .players()
        .iter()
        .any(|p| p.entity_id == player && can_attack_player(&player_facts(p)));
    if !attackable {
        return;
    }
    let holding = record::of(world, id)
        .is_some_and(|data| data.phases.current == phases::DragonPhase::HoldingPattern);
    if !holding {
        return;
    }
    record::set_phase(world, id, phases::DragonPhase::StrafePlayer);
    if let Some(data) = record::of_mut(world, id) {
        data.phases.strafe_target = Some(EntityRef::Player(player));
    }
}

/// The dragon's killing blow (`EnderDragon.handleKillingBlow`): unless it is sitting, it keeps
/// one health and enters the dying phase instead of dying. Returns whether it took over.
pub fn handle_killing_blow(cx: &mut MobCtx<'_>) -> bool {
    let sitting = record::of(cx.world, cx.id).is_some_and(|data| data.phases.is_sitting());
    if sitting {
        return false;
    }
    record::set_phase(cx.world, cx.id, phases::DragonPhase::Dying);
    let type_id = cx.base().type_id;
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id) {
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            return true;
        };
        mob.living.health = 1.0;
        if let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID") {
            entity
                .base
                .data
                .set(slot, crate::entity::data::DataValue::Float(1.0));
        }
    }
    true
}

/// The dragon's own `tickDeath` ([`death::tick_death`]), `Some` when it took over (with
/// whether the dragon was removed).
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> Option<bool> {
    death::tick_death(world, id)
}

/// `mobInteract`: nothing (the dragon is not interactable).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// Discards the dragon `id` (the scan of a world with no exit portal does `dragon.discard()`).
pub fn remove_dragon(world: &mut dyn BlockWorld, id: i32) {
    crate::entity::mob::remove_mob(world, id, crate::entity::RemovalReason::Discarded);
}

/// `canAttack(target)`: `target.canBeSeenAsEnemy()`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    let _ = cx;
    can_attack_player(target)
}

/// [`can_attack`] without the mob's context, for the phases' searches: not switched off on
/// peaceful, and never a creative, spectator, dead or invulnerable target.
pub(crate) fn can_attack_player(target: &LivingFacts) -> bool {
    can_be_seen_as_enemy(target)
}

/// `canUseNonMeleeWeapon(stack)`: false.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base one.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity`: the victim's drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::super::sounds::sound_id;
    MobSoundSet {
        ambient: sound("minecraft:entity.ender_dragon.ambient"),
        hurt: sound("minecraft:entity.ender_dragon.hurt"),
        death: sound("minecraft:entity.ender_dragon.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: the dragon's experience comes from its death animation, so the
/// ordinary reward is none.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let _ = cx;
    0
}

/// `removeWhenFarAway`: the dragon never despawns (`checkDespawn` empty).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = named;
    matches!(
        species,
        crate::entity::mob::species::Species::EnderDragon(_)
    )
    .then_some(false)
}

/// `isFood`: the dragon eats nothing.
pub fn is_food(item: plank_items::ItemId) -> bool {
    let _ = item;
    false
}

/// The dragon's part of `setTarget`: nothing.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The dragon's goals: none, so the move control is never asked to run.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut crate::entity::ai::control::MoveControl,
    jump: &mut crate::entity::ai::control::JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `getMaxHeadYRot`: the mob default (75).
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// The dragon's `move` with `noPhysics`: the position by the motion, the collision flags
/// cleared.
pub fn move_by(world: &mut dyn BlockWorld, id: i32, delta: Vec3) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.pos = Vec3::new(
        entity.base.pos.x + delta.x,
        entity.base.pos.y + delta.y,
        entity.base.pos.z + delta.z,
    );
    entity.base.horizontal_collision = false;
    entity.base.vertical_collision = false;
    entity.base.vertical_collision_below = false;
    entity.base.minor_horizontal_collision = false;
    world.context().entities.moved(id);
}

/// The NBT keys the kind's codec owns (the record's).
pub const NBT_KEYS: &[&str] = record::KEYS;

/// Reads the record's keys (the species codec's `load`).
pub fn load(data: &mut EnderDragonData, nbt: &Compound) {
    data.load(nbt);
}

/// Writes the record's keys (the species codec's `save`).
pub fn save(data: &EnderDragonData, out: &mut Compound) {
    data.save(out);
}
