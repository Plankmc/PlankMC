//! `minecraft:creeper` (M11b CS, research `m11b-species.md`): goals, the swell, the explosion,
//! ignition and the fall's fuse.
//!
//! **Goals** ([`register_goals`], insertion order): float 1, swell 2 ([`SwellGoal`]), avoid
//! ocelots 3 and cats 3 (6 blocks, 1.0 / 1.2), melee 4 (1.0, not following unseen targets),
//! water-avoiding stroll 5 (0.8), look at players within 8 (6), random look 6; targets the
//! nearest player 1 (must see), hurt-by 2.
//!
//! **The swell** ([`tick`], `Creeper.tick` before the living tick, while alive): the old swell
//! is kept, an ignited creeper swells (direction 1), a swell starting from 0 plays
//! `entity.creeper.primed` (1.0, 0.5), the swell moves by the direction (not below 0) and at the
//! fuse (`Fuse`, 30) the creeper explodes. The direction is the synched `DATA_SWELL_DIR` (−1
//! by default); the swell goal sets it.
//!
//! **The explosion** ([`explode`]): radius `ExplosionRadius` (3), doubled when powered; Paper's
//! `ExplosionPrimeEvent` ([`crate::hooks::GameHooks::explosion_prime`]) may cancel it (the swell
//! restarts at 0 and the ignited flag clears) or change the radius and fire; then M10's
//! explosion at the creeper's feet with the mob interaction (`mob_griefing`,
//! `mob_explosion_drop_decay`) and `player_explosion` damage caused by the creeper, a lingering
//! cloud of the creeper's effects (radius 2.5, −0.5 per use, wait 10, duration 300, durations
//! scaled by 0.25) and the creeper's removal (Paper's cause `EXPLODE`, a discard) after its
//! effects' death behaviour (`triggerOnDeathMobEffects`, as the official `explodeCreeper`
//! runs it before the discard).
//!
//! **Ignition** ([`interact`]): an item of `#creeper_igniters` (flint and steel, fire charges)
//! plays its use sound for everyone but the player with the pitch `E.nextFloat() × 0.4 + 0.8`,
//! sets the ignited flag through Paper's `CreeperIgniteEvent`
//! ([`crate::hooks::GameHooks::creeper_ignite`]) and succeeds; the item's damage or use is the
//! application's (the player port cannot change a hand). A loaded `ignited` flag is set without
//! the event.
//!
//! **Falls** ([`on_fall`]): a landing adds `⌊fall distance × 1.5⌋` to the swell, capped at the
//! fuse less 5. With a target the comfortable fall is `⌊health − 1 + 3⌋`
//! ([`max_fall_distance`]).
//!
//! A creeper's melee hit deals nothing (`doHurtTarget` succeeds without damage,
//! [`hurts_target`]); goats are never targeted ([`refuses_target`]).
//!
//! **Lightning** (M11c1 LT, [`thunder_hit`]): the base hit, then the charge through Paper's
//! `CreeperPowerEvent`; a charged creeper's kill drops one head per creeper ([`charged_skull`]).
//!
//! Known gaps: `gameEvent(PRIME_FUSE)` is not emitted (no game events in the domain).

use plank_items::codec::Codec;
use plank_items::components::potion::{
    EffectDetails, MobEffectInstance as ItemEffect, PotionContents,
};
use plank_items::ops::NbtOps;
use plank_items::registry::Ref;
use plank_items::{ItemId, ItemStack};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{CreeperData, Species};
use super::super::{Mob, MobCtx};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{AvoidEntityGoal, FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, dist_sqr,
};
use crate::entity::ai::goal::{Flags, GoalKind, MOVE};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::cloud::{AreaEffectCloud, HEIGHT, set_radius};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason, add_fresh_entity};
use crate::hooks::{CreeperIgnite, Decision, ExplosionPrime};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::explosion::{self, ExplosionDamage, ExplosionParams, ExplosionVisuals};
use crate::world::game_event::{GameEvent, GameEventContext};

/// The lingering cloud's radius.
const CLOUD_RADIUS: f32 = 2.5;
/// The lingering cloud's radius change per application.
const CLOUD_RADIUS_ON_USE: f32 = -0.5;
/// The lingering cloud's wait time.
const CLOUD_WAIT_TIME: i32 = 10;
/// The lingering cloud's duration.
const CLOUD_DURATION: i32 = 300;
/// The lingering cloud's potion duration scale.
const CLOUD_DURATION_SCALE: f32 = 0.25;

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let exact = |name: &str| EntityClass::Exact(crate::entity::types::type_id(name).unwrap_or(-1));
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(2, GoalKind::Swell(SwellGoal::default()));
    goals.add(
        3,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(
            exact("minecraft:ocelot"),
            6.0,
            1.0,
            1.2,
        )),
    );
    goals.add(
        3,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(exact("minecraft:cat"), 6.0, 1.0, 1.2)),
    );
    goals.add(
        4,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false)),
    );
    goals.add(
        5,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.8)),
    );
    goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        6,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
    targets.add(2, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new())));
}

/// The creeper fields of the mob in `cx`, if it is a creeper.
fn data<'a>(cx: &'a MobCtx<'_>) -> Option<&'a CreeperData> {
    match &cx.entity()?.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Creeper(data) => Some(data),
            _ => None,
        },
        _ => None,
    }
}

/// The creeper fields and synched data of the stored creeper `entity`.
fn parts(entity: &mut Entity) -> Option<(&mut CreeperData, &mut SynchedData, i32)> {
    let type_id = entity.base.type_id;
    match &mut entity.kind {
        EntityKind::Mob(mob) => match &mut mob.species {
            Species::Creeper(data) => Some((data, &mut entity.base.data, type_id)),
            _ => None,
        },
        _ => None,
    }
}

/// Runs `f` on the creeper fields and synched data of the mob in `cx`.
fn with_data<R>(
    cx: &mut MobCtx<'_>,
    f: impl FnOnce(&mut CreeperData, &mut SynchedData, i32) -> R,
) -> Option<R> {
    let id = cx.id;
    let entity = cx.world.context().entities.get_mut(id)?;
    let (data, synched, type_id) = parts(entity)?;
    Some(f(data, synched, type_id))
}

/// Sets the synched value `name` of a creeper to `value`, or back to its default.
fn sync_slot(synched: &mut SynchedData, type_id: i32, name: &str, value: DataValue, default: bool) {
    let Some(slot) = index(type_id, name) else {
        return;
    };
    if default {
        synched.reset(slot);
    } else {
        synched.set(slot, value);
    }
}

/// Writes a creeper's synched values (`DATA_SWELL_DIR`, `DATA_IS_POWERED`,
/// `DATA_IS_IGNITED`) into `synched`; a default value is left unset.
pub fn sync(type_id: i32, data: &CreeperData, synched: &mut SynchedData) {
    sync_slot(
        synched,
        type_id,
        "DATA_SWELL_DIR",
        DataValue::Int(data.swell_dir),
        data.swell_dir == -1,
    );
    sync_slot(
        synched,
        type_id,
        "DATA_IS_POWERED",
        DataValue::Boolean(data.powered),
        !data.powered,
    );
    sync_slot(
        synched,
        type_id,
        "DATA_IS_IGNITED",
        DataValue::Boolean(data.ignited),
        !data.ignited,
    );
}

/// `getSwellDir`.
pub fn swell_dir(cx: &MobCtx<'_>) -> i32 {
    data(cx).map_or(-1, |data| data.swell_dir)
}

/// `setSwellDir(dir)`.
pub fn set_swell_dir(cx: &mut MobCtx<'_>, dir: i32) {
    with_data(cx, |data, synched, type_id| {
        data.swell_dir = dir;
        sync(type_id, data, synched);
    });
}

/// Sets the ignited flag directly (no event: a load, or the cancelled explosion's reset).
fn set_ignited_flag(cx: &mut MobCtx<'_>, ignited: bool) {
    with_data(cx, |data, synched, type_id| {
        data.ignited = ignited;
        sync(type_id, data, synched);
    });
}

/// `ignite`: Paper's `setIgnited(true)`, with `entity.creeper_ignite` when the flag changes.
pub fn ignite(cx: &mut MobCtx<'_>) {
    let Some(current) = data(cx).map(|data| data.ignited) else {
        return;
    };
    if current {
        return;
    }
    let event = CreeperIgnite {
        entity: cx.id,
        ignited: true,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let ignited = match hooks.ask(|hooks| hooks.creeper_ignite(scope, &event)) {
        Decision::Cancel => return,
        Decision::Modify(value) => value,
        Decision::Allow => true,
    };
    set_ignited_flag(cx, ignited);
}

/// `Creeper.tick`'s own part, before the living tick (see the module documentation): `true`
/// when the creeper exploded and left the level.
pub fn tick(cx: &mut MobCtx<'_>) -> bool {
    let alive = cx.entity().is_some_and(|entity| {
        entity.base.is_alive()
            && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
    });
    if !alive {
        return false;
    }
    let Some(ignited) = data(cx).map(|data| data.ignited) else {
        return false;
    };
    with_data(cx, |data, _, _| data.old_swell = data.swell);
    if ignited {
        set_swell_dir(cx, 1);
    }
    let Some((dir, swell)) = data(cx).map(|data| (data.swell_dir, data.swell)) else {
        return false;
    };
    if dir > 0 && swell == 0 {
        if let Some(sound) = sound_id("minecraft:entity.creeper.primed") {
            cx.sound(sound, 1.0, 0.5);
        }
        let position = cx.base().pos;
        cx.world.post_game_event(
            GameEvent::PRIME_FUSE,
            position,
            &GameEventContext::of(EntityRef::Stored(cx.id)),
        );
    }
    let fused = with_data(cx, |data, _, _| {
        data.swell = (data.swell + dir).max(0);
        let max = i32::from(data.max_swell);
        if data.swell >= max {
            data.swell = max;
            true
        } else {
            false
        }
    });
    fused == Some(true) && explode(cx)
}

/// `explodeCreeper` (see the module documentation): `true` when the creeper exploded and left
/// the level.
pub fn explode(cx: &mut MobCtx<'_>) -> bool {
    let Some((radius, powered)) = data(cx).map(|data| (data.explosion_radius, data.powered)) else {
        return false;
    };
    let multiplier = if powered { 2.0 } else { 1.0 };
    let event = ExplosionPrime {
        entity: cx.id,
        radius: f32::from(radius) * multiplier,
        fire: false,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let (radius, fire) = match hooks.ask(|hooks| hooks.explosion_prime(scope, &event)) {
        Decision::Cancel => {
            with_data(cx, |data, _, _| data.swell = 0);
            set_ignited_flag(cx, false);
            return false;
        }
        Decision::Modify(changed) => changed,
        Decision::Allow => (event.radius, event.fire),
    };
    let me = EntityRef::Stored(cx.id);
    let feet = cx.base().pos;
    let rules = cx.rules();
    let params = ExplosionParams {
        center: feet,
        radius,
        fire,
        interaction: explosion::mob_interaction(&rules),
        source: Some(me),
        // `getIndirectSourceEntity` of a living source is itself; the position is carried for
        // the victims' hurt, which is drained after the creeper left (as the TNT's).
        damage_source: Some(DamageSource {
            kind: "minecraft:player_explosion".to_owned(),
            direct: Some(me),
            causing: Some(me),
            position: Some(feet),
        }),
        damage: ExplosionDamage::DEFAULT,
        particles: ExplosionVisuals::DEFAULT,
        sets_impulse: false,
        indirect_source: None,
    };
    explosion::explode(cx.world, params);
    spawn_lingering_cloud(cx);
    // `triggerOnDeathMobEffects(KILLED)`, then `discard()`: the creeper still dies through
    // its death path (its effects run) even though the removal is a discard (Paper's cause
    // `EXPLODE`).
    super::super::death_effects_on_removed(cx.world, cx.id);
    super::super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
    true
}

/// `spawnLingeringCloud`: a cloud of the creeper's active effects, if any (see the module
/// documentation); owned by the creeper.
fn spawn_lingering_cloud(cx: &mut MobCtx<'_>) -> Option<i32> {
    let entity = cx.entity()?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    if mob.living.effects.is_empty() {
        return None;
    }
    let effects: Vec<ItemEffect> = mob
        .living
        .effects
        .iter()
        .filter_map(|instance| {
            Some(ItemEffect {
                effect: Ref::from_id(instance.effect)?,
                details: details_of(instance),
            })
        })
        .collect();
    let owner = entity.base.uuid;
    let pos = entity.base.pos;
    let type_id = crate::entity::types::type_id("minecraft:area_effect_cloud")?;
    let contents = PotionContents {
        custom_effects: effects,
        ..PotionContents::default()
    };
    let context = cx.world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let mut base = EntityBase::new(id, uuid, type_id, pos, CLOUD_RADIUS * 2.0, HEIGHT);
    let mut cloud = AreaEffectCloud {
        owner: Some(owner),
        radius_on_use: CLOUD_RADIUS_ON_USE,
        duration: CLOUD_DURATION,
        wait_time: CLOUD_WAIT_TIME,
        potion_contents: contents.encode(&NbtOps).ok(),
        potion_duration_scale: CLOUD_DURATION_SCALE,
        ..AreaEffectCloud::default()
    };
    set_radius(&mut base, &mut cloud, CLOUD_RADIUS);
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla's float of the duration"
    )]
    let per_tick = -cloud.radius / CLOUD_DURATION as f32;
    cloud.radius_per_tick = per_tick;
    Some(add_fresh_entity(
        cx.world,
        Entity {
            base,
            kind: EntityKind::AreaEffectCloud(cloud),
        },
    ))
}

/// An active effect as an item component's effect (`new MobEffectInstance(effect)`).
fn details_of(instance: &crate::living::effects::MobEffectInstance) -> EffectDetails {
    EffectDetails {
        amplifier: instance.amplifier,
        duration: instance.duration,
        ambient: instance.ambient,
        show_particles: instance.visible,
        show_icon: instance.show_icon,
        hidden_effect: instance
            .hidden
            .as_deref()
            .map(|hidden| Box::new(details_of(hidden))),
    }
}

/// `mobInteract`: ignition with `#creeper_igniters` (see the module documentation); `Pass`
/// otherwise.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if !super::cow::item_tagged(item, "minecraft:creeper_igniters") {
        return InteractionResult::Pass;
    }
    let fire_charge = ItemId::from_name("minecraft:fire_charge") == Some(item);
    let sound = sound_id(if fire_charge {
        "minecraft:item.firecharge.use"
    } else {
        "minecraft:item.flintandsteel.use"
    });
    let pitch = cx.e().next_float() * 0.4 + 0.8;
    let source = cx.mob().sound_source();
    let pos = cx.base().pos;
    if let Some(sound) = sound {
        cx.world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source,
            pos,
            volume: 1.0,
            pitch,
            except: Some(player),
        });
    }
    ignite(cx);
    InteractionResult::Success(SwingSource::Client)
}

/// `causeFallDamage`'s creeper part, after the living fall damage: the swell grows by
/// `⌊distance × 1.5⌋`, at most to the fuse less 5.
pub fn on_fall(cx: &mut MobCtx<'_>, distance: f64) {
    with_data(cx, |data, _, _| {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
        let gain = (distance * 1.5) as i32;
        data.swell = data.swell.saturating_add(gain);
        let cap = i32::from(data.max_swell) - 5;
        if data.swell > cap {
            data.swell = cap;
        }
    });
}

/// `getMaxFallDistance`: 3 without a target, else `⌊health − 1 + 3⌋`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
pub fn max_fall_distance(has_target: bool, health: f32) -> i32 {
    if has_target {
        (health - 1.0 + 3.0).floor() as i32
    } else {
        3
    }
}

/// `doHurtTarget`: a creeper's hit always succeeds and deals nothing.
pub fn hurts_target(mob: &Mob) -> bool {
    !matches!(mob.species, Species::Creeper(_))
}

/// The mob's sound events: no ambient sound.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: None,
        hurt: sound_id("minecraft:entity.creeper.hurt"),
        death: sound_id("minecraft:entity.creeper.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `SwellGoal`: while the target is close the creeper swells, else it shrinks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SwellGoal {
    /// `target`: the target at `start`.
    pub target: Option<EntityRef>,
}

impl SwellGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "SwellGoal"
    }

    /// `canUse`: swelling already, or a live target within 3 blocks.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if swell_dir(cx.mob) > 0 {
            return true;
        }
        let pos = cx.mob.base().pos;
        cx.mob
            .target()
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| facts.alive && dist_sqr(pos, facts.pos) < 9.0)
    }

    /// `canContinueToUse`: `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the navigation stops; the target is kept.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
        self.target = cx.mob.target();
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.target = None;
    }

    /// `tick`: swell (1) while the kept target lives, is within 7 blocks, is not a creative
    /// or spectator player (Paper's MC-179072 fix) and is seen; else shrink (−1).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let facts = self.target.and_then(|target| cx.mob.living(target));
        let dir = match (self.target, facts) {
            (Some(target), Some(facts)) if facts.alive => {
                let far = dist_sqr(cx.mob.base().pos, facts.pos) > 49.0;
                let exempt = facts.is_player && (facts.creative || facts.spectator);
                if far || exempt || !cx.sensing.has_line_of_sight(cx.mob, target) {
                    -1
                } else {
                    1
                }
            }
            _ => -1,
        };
        set_swell_dir(cx.mob, dir);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests;

/// `Creeper.thunderHit` (M11c1 LT): the base `Entity.thunderHit` first (fire and damage), then
/// Paper's `CreeperPowerEvent` ([`crate::hooks::GameHooks::creeper_power`], cause
/// `LIGHTNING`); unless it is cancelled the creeper is charged (`DATA_IS_POWERED`).
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> crate::entity::lightning::ThunderOutcome {
    use crate::entity::lightning::{ThunderOutcome, base_hit};
    use crate::hooks::{CreeperPower, PowerCause};
    base_hit(
        &mut *cx.world,
        &mut *cx.players,
        EntityRef::Stored(cx.id),
        bolt,
    );
    if data(cx).is_none() {
        return ThunderOutcome::Handled;
    }
    let event = CreeperPower {
        entity: cx.id,
        bolt: Some(bolt),
        cause: PowerCause::Lightning,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.creeper_power(scope, &event)),
        Decision::Cancel
    ) {
        return ThunderOutcome::Handled;
    }
    with_data(cx, |data, synched, type_id| {
        data.powered = true;
        sync(type_id, data, synched);
    });
    ThunderOutcome::Handled
}

/// `Creeper.killedEntity` with the creeper as the killer: the base answer (the drops go on).
/// The charged creeper's head is Paper's `killedEntityPreEvent` ([`charged_skull`]).
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// The head `charged_creeper/root` gives for a victim of type `victim_type`: its entries are
/// single items behind exact type conditions (piglin, creeper, skeleton, wither skeleton,
/// zombie), so the table draws nothing.
fn charged_creeper_head(victim_type: &str) -> Option<&'static str> {
    match victim_type {
        "minecraft:piglin" => Some("minecraft:piglin_head"),
        "minecraft:creeper" => Some("minecraft:creeper_head"),
        "minecraft:skeleton" => Some("minecraft:skeleton_skull"),
        "minecraft:wither_skeleton" => Some("minecraft:wither_skeleton_skull"),
        "minecraft:zombie" => Some("minecraft:zombie_head"),
        _ => None,
    }
}

/// Paper's `Creeper.killedEntityPreEvent` of the stored mob `killer` killing `victim` (run
/// before the victim's drops are captured, M11c1 LT): a charged creeper that has not dropped
/// a head yet and may drop loot (`mob_drops`) rolls `charged_creeper/root` for the victim; the
/// head joins the victim's captured drops first. `droppedSkulls` is set after the death event
/// ([`mark_dropped_skulls`]). `None` for any other killer.
pub fn charged_skull(world: &dyn BlockWorld, killer: i32, victim: i32) -> Option<ItemStack> {
    let entities = &world.context_ref().entities;
    let creeper = entities.get(killer)?;
    let EntityKind::Mob(mob) = &creeper.kind else {
        return None;
    };
    let Species::Creeper(data) = &mob.species else {
        return None;
    };
    if !data.powered || data.dropped_skulls || !world.context_ref().rules.mob_drops {
        return None;
    }
    let victim_type = crate::entity::types::type_name(entities.get(victim)?.base.type_id)?;
    let head = charged_creeper_head(victim_type)?;
    Some(ItemStack::of(ItemId::from_name(head)?, 1))
}

/// `droppedSkulls = true` of the stored creeper `killer` (Paper's post-death-event task).
pub fn mark_dropped_skulls(world: &mut dyn BlockWorld, killer: i32) {
    if let Some(entity) = world.context().entities.get_mut(killer)
        && let Some((data, _, _)) = parts(entity)
    {
        data.dropped_skulls = true;
    }
}

/// `Creeper.setTarget`'s filter: a goat is never accepted, whatever sets the target. The
/// source tests `target instanceof Goat` on the raw argument, so a goat that left the level is
/// still refused by its type.
pub fn refuses_target(cx: &MobCtx<'_>, target: Option<EntityRef>) -> bool {
    let Some(target) = target else {
        return false;
    };
    let type_id = match target {
        EntityRef::Player(_) => return false,
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.type_id),
    };
    type_id
        .is_some_and(|type_id| crate::entity::types::type_name(type_id) == Some("minecraft:goat"))
}
