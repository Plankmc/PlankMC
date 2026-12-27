//! Living for stored mobs (M11a design §3.2, MB): the [`crate::living::LivingCtx`] of a mob
//! record and the mob as a damage victim.
//!
//! The living state leaves the record while a living rule runs on it ([`with_living`]) and
//! goes back after. [`EntityBase`] is the single source of truth for the fire ticks, the air,
//! the frozen ticks, the temporary invulnerability and the fall distance (design §3.1 rule
//! 5): they are copied into the state before the rule and back after it.
//!
//! The rules' outbox is translated into the entity outbox: entity events, sounds (at the mob,
//! in its category; none for a silent mob), the motion sync (`hurtMarked`) and the synched
//! health, and the `damage_event` packet ([`EntityEvent::DamageEvent`]). Events with no
//! entity-outbox form for a mob (combat and player-only events) are dropped here; the tracker
//! sends the health and the motion.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::spawn::SoundKind;
use super::{Mob, MobCtx, scale_of, scaled_dimensions};
use crate::entity::events::EntityEvent;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityBase, EntityKind, EntityRef};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::{
    Abilities, LivingCtx, LivingEvent, LivingEvents, LivingState, SourceEntity,
    default_source_entity, empty_stack,
};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// The [`LivingCtx`] of the stored mob `id`: its real type, not a player, its equipment from
/// the mob state, position, motion, UUID and eyes from its base.
pub struct StoredMobLiving<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The mob's entity id.
    pub id: i32,
    /// The living rules' outbox, translated into entity events afterwards.
    pub events: LivingEvents,
}

impl StoredMobLiving<'_> {
    fn base(&self) -> Option<&EntityBase> {
        self.world
            .context_ref()
            .entities
            .get(self.id)
            .map(|e| &e.base)
    }

    fn base_mut(&mut self) -> Option<&mut EntityBase> {
        let id = self.id;
        self.world
            .context()
            .entities
            .get_mut(id)
            .map(|e| &mut e.base)
    }

    fn mob(&self) -> Option<&Mob> {
        match self
            .world
            .context_ref()
            .entities
            .get(self.id)
            .map(|e| &e.kind)
        {
            Some(EntityKind::Mob(mob)) => Some(mob),
            _ => None,
        }
    }
}

impl LivingCtx for StoredMobLiving<'_> {
    fn entity_id(&self) -> i32 {
        self.id
    }

    fn hurt_server(&mut self, health: f32) {
        crate::village::raid_live::raider_hurt(self.world, self.id, health);
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut *self.world
    }

    fn stop_sleeping(&mut self) {
        let mut players = NoPlayers;
        MobCtx {
            world: &mut *self.world,
            players: &mut players,
            id: self.id,
        }
        .stop_sleeping();
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        match self.mob() {
            Some(mob) => mob.mob.equipment.get(slot),
            None => empty_stack(),
        }
    }

    fn abilities(&self) -> Abilities {
        Abilities::default()
    }

    fn main_arm_is_right(&self) -> bool {
        self.mob().is_none_or(|mob| !mob.mob.left_handed)
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn on_scale_changed(&mut self, scale: f32) {
        let id = self.id;
        let Some(entity) = self.world.context().entities.get_mut(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let (width, height) = super::box_dimensions_at(mob, entity.base.type_id, scale);
        entity.base.width = width;
        entity.base.height = height;
        self.world.context().entities.moved(id);
    }

    fn entity_type(&self) -> &'static str {
        self.base()
            .and_then(|base| crate::entity::types::type_name(base.type_id))
            .unwrap_or("")
    }

    fn is_silent(&self) -> bool {
        self.base().is_some_and(|base| base.silent)
    }

    fn sound_source(&self) -> crate::world::events::SoundSource {
        self.mob()
            .map_or(crate::world::events::SoundSource::Players, |mob| {
                mob.sound_source()
            })
    }

    fn is_player(&self) -> bool {
        false
    }

    fn position(&self) -> Vec3 {
        self.base().map_or(Vec3::ZERO, |base| base.pos)
    }

    fn yaw(&self) -> f32 {
        self.base().map_or(0.0, |base| base.yaw)
    }

    fn motion(&self) -> Vec3 {
        self.base().map_or(Vec3::ZERO, |base| base.motion)
    }

    fn set_motion(&mut self, motion: Vec3) {
        if let Some(base) = self.base_mut() {
            base.motion = motion;
        }
    }

    fn on_ground(&self) -> bool {
        self.base().is_some_and(|base| base.on_ground)
    }

    fn in_water(&self) -> bool {
        self.base().is_some_and(|base| base.physics.in_water)
    }

    fn invulnerable(&self) -> bool {
        self.base().is_some_and(|base| base.invulnerable)
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        let id = self.id;
        if let Some(EntityKind::Mob(mob)) = self
            .world
            .context()
            .entities
            .get_mut(id)
            .map(|e| &mut e.kind)
        {
            mob.mob.equipment.set(slot, stack);
        }
    }

    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        default_source_entity(self.world, entity)
    }

    fn uuid(&self) -> u128 {
        self.base().map_or(0, |base| base.uuid)
    }

    fn pitch(&self) -> f32 {
        self.base().map_or(0.0, |base| base.pitch)
    }

    fn eye_position(&self) -> Vec3 {
        let (Some(base), Some(mob)) = (self.base(), self.mob()) else {
            return Vec3::ZERO;
        };
        let (_, _, eye) =
            scaled_dimensions(base.type_id, &mob.species, mob.is_baby(), scale_of(mob));
        super::eye_at(base.pos, eye)
    }
}

/// Runs `f` on the living state of the stored mob `id` with its [`LivingCtx`] (rule 5's
/// mirror around it), then puts the state back (unless the record left the store) and returns
/// what `f` returned with the rules' events, untranslated.
fn run_living<R>(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
) -> Option<(R, Vec<LivingEvent>)> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    let mut state = std::mem::take(&mut mob.living);
    let base = &entity.base;
    state.fire_ticks = base.remaining_fire_ticks;
    state.air = base.air;
    state.ticks_frozen = base.ticks_frozen;
    state.invulnerable_time = base.invulnerable_time;
    state.fall_distance = base.fall_distance;
    let mut ctx = StoredMobLiving {
        world: &mut *world,
        id,
        events: LivingEvents::new(),
    };
    let result = f(&mut state, &mut ctx);
    let events = ctx.events.take();
    if let Some(entity) = world.context().entities.get_mut(id) {
        let base = &mut entity.base;
        base.remaining_fire_ticks = state.fire_ticks;
        base.air = state.air;
        base.ticks_frozen = state.ticks_frozen;
        base.invulnerable_time = state.invulnerable_time;
        base.fall_distance = state.fall_distance;
        if let EntityKind::Mob(mob) = &mut entity.kind {
            mob.living = state;
        }
    }
    Some((result, events))
}

/// Runs `f` on the living state of the stored mob `id` with its [`LivingCtx`]; `None` when
/// there is no such mob. The rules' events go to the entity outbox (see the module
/// documentation).
pub fn with_living<R>(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
) -> Option<R> {
    let (result, events) = run_living(world, id, f)?;
    dispatch(world, id, events, false);
    Some(result)
}

/// `LivingEntity.tickEffects` of the stored mob `id`: the living rule
/// ([`crate::living::effects::tick_effects`]) turn by turn, with the harm of an effect going
/// through the whole [`hurt_stored`] (the sounds, the kind's part and the death), as an
/// effect's tick calls the entity's `hurtServer`. The effects after a death still take
/// their turn.
pub fn tick_effects(world: &mut dyn BlockWorld, id: i32) {
    use crate::living::effects::{begin_ticking, finish_ticking, harm_of_turn, tick_one};
    let Some((effects, tick_count)) = with_living(world, id, begin_ticking) else {
        return;
    };
    for effect in effects {
        let Some(harm) = with_living(world, id, |state, ctx| {
            harm_of_turn(state, &*ctx, effect, tick_count)
        }) else {
            return;
        };
        if let Some((kind, amount)) = harm {
            hurt_stored(world, id, &DamageSource::of(kind), amount);
        }
        with_living(world, id, |state, ctx| {
            tick_one(state, ctx, effect, tick_count, harm.is_some());
        });
    }
    with_living(world, id, finish_ticking);
}

/// `LivingEntity.addEffect(effect)` on the stored mob `id` (what `/effect give` calls): `true`
/// when the effect was added or changed an existing one, `false` when the mob refuses it
/// (immunity, [`crate::living::effects::can_be_affected`]), it changes nothing, or `id` is no
/// mob. A player takes the same rule through [`crate::living::effects::add_effect`].
pub fn give_effect(
    world: &mut dyn BlockWorld,
    id: i32,
    effect: crate::living::effects::MobEffectInstance,
) -> bool {
    with_living(world, id, |state, ctx| {
        crate::living::effects::add_effect(state, ctx, effect)
    })
    .unwrap_or(false)
}

/// `LivingEntity.isInvulnerableTo(source)` of the stored mob `id`: the base gate, the equipped
/// immunities and a digging or emerging warden.
pub fn is_invulnerable_to(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    super::kinds::warden::before_hurt(world, id, source, 0.0).is_some()
        || with_living(world, id, |state, ctx| {
            crate::living::damage::is_invulnerable_to(state, ctx, source, None)
        })
        .unwrap_or(false)
}

/// `LivingEntity.removeEffect(effect)` on the stored mob `id` (`/effect clear <effect>`):
/// `true` when the mob had it (or the removal is deferred while its effects tick).
pub fn clear_effect(world: &mut dyn BlockWorld, id: i32, effect: u32) -> bool {
    with_living(world, id, |state, ctx| {
        crate::living::effects::remove_effect(state, ctx, effect)
    })
    .unwrap_or(false)
}

/// `LivingEntity.removeAllEffects()` on the stored mob `id` (`/effect clear`): `true` when it
/// had any.
pub fn clear_all_effects(world: &mut dyn BlockWorld, id: i32) -> bool {
    with_living(world, id, crate::living::effects::remove_all_effects).unwrap_or(false)
}

/// Whether `hurtServer` of the multipart mob or child hitbox `id` answers "hurt" for this hit,
/// whatever the living pipeline then does: every hit that leaves 0.01 damage after the part's
/// rule and is not refused outright, one inside the hurt cooldown or from a source that takes
/// no health too (`EnderDragon.hurt`). `false` for anything else. Asked before the hurt.
pub fn part_takes(world: &dyn BlockWorld, id: i32, source: &DamageSource, amount: f32) -> bool {
    world
        .context_ref()
        .entities
        .part_route(id, amount)
        .is_some_and(|(parent, damage)| {
            damage >= 0.01
                && !crate::entity::mob::kinds::ender_dragon::refuses_hit(world, parent, source)
        })
}

/// `hurtServer` of the stored mob `id`: the damage pipeline over its living state, then the
/// mob's part (design §3.2, research M2.5): `noActionTime = 0` (once past the invulnerability
/// and death gates), the attacker memories (`lastHurtByMob` with its stamp, unless the source
/// is `#no_anger`; `lastHurtByPlayer` for 100 ticks), the species' hurt sound with the
/// ambient timer reset, [`super::kinds::on_hurt`], on a death [`super::death::die`], then
/// [`super::kinds::after_hurt`]. A missing or non-mob record refuses.
pub fn hurt_stored(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> HurtOutcome {
    // M11c2 MP: a hit on a multipart entity's child hitbox routes to the parent with the
    // part's rule (`EnderDragonPart.hurtServer` delegates to `EnderDragon.hurt`).
    let (id, amount) = match world.context_ref().entities.part_route(id, amount) {
        Some((parent, damage)) => (parent, damage),
        None => (id, amount),
    };
    // ES: the enderman's `hurtServer` before the living one (projectile evasion).
    if let Some(outcome) = super::kinds::before_hurt(world, id, source, amount) {
        return outcome;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return HurtOutcome::default();
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return HurtOutcome::default();
    };
    let bypasses = source.is_tagged("minecraft:bypasses_invulnerability");
    let vulnerable = entity.base.is_alive() && (!entity.base.invulnerable || bypasses);
    if vulnerable && !mob.living.is_dead_or_dying() {
        mob.mob.body.no_action_time = 0;
    }
    // `Bat.hurtServer`: a resting bat wakes before the living hurt (M11b BJ).
    if super::kinds::bat::mob_resting(mob) {
        super::kinds::bat::wake_on_hurt(world, id, vulnerable);
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return HurtOutcome::default();
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return HurtOutcome::default();
    };
    let slept = mob.mob.sleeping_pos.is_some();
    // `Armadillo.hurtServer`: a scared armadillo takes `(amount - 1) / 2`.
    let amount = super::kinds::armadillo::scared_damage(mob, amount);
    let Some((outcome, events)) = run_living(world, id, |state, ctx| {
        crate::living::damage::hurt(state, ctx, source, amount)
    }) else {
        return HurtOutcome::default();
    };
    // The living state is out of the record while the pipeline wakes the body: the standing
    // box takes the mob's scale only now.
    if slept {
        super::refresh_dimensions_world(world, id);
    }
    if outcome.hurt || outcome.blocked > 0.0 {
        remember_attackers(world, id, source);
    }
    dispatch(world, id, events, true);
    let mut players = NoPlayers;
    let alive = world.context_ref().entities.get(id).is_some();
    if alive {
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        super::kinds::on_hurt(&mut cx, source, &outcome);
    }
    if outcome.died {
        super::death::die(world, id, source);
    }
    // `Zombie.hurtServer` rolls its reinforcements after the living `hurtServer`, death
    // included.
    if world.context_ref().entities.get(id).is_some() {
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        super::kinds::after_hurt(&mut cx, source, &outcome);
    }
    outcome
}

/// `resolveMobResponsibleForDamage`: the source's causing entity when it is a LIVING entity
/// and the damage is not `#no_anger` (nor a wind charge against
/// `#no_anger_from_wind_charge`); `None` otherwise. Shared by the attacker memory and the
/// villager's reputation.
pub fn responsible_mob(
    world: &dyn BlockWorld,
    id: i32,
    source: &DamageSource,
) -> Option<EntityRef> {
    let causing = source.causing?;
    let living = match causing {
        EntityRef::Player(player) => world.players().iter().any(|p| p.entity_id == player),
        EntityRef::Stored(other) => world
            .context_ref()
            .entities
            .get(other)
            .is_some_and(|e| matches!(e.kind, EntityKind::Mob(_))),
    };
    if !living {
        return None;
    }
    let wind_immune = source.kind == "minecraft:wind_charge"
        && entity_type_tagged(type_of(world, id), "minecraft:no_anger_from_wind_charge");
    let no_anger = source.is_tagged("minecraft:no_anger") || wind_immune;
    (!no_anger).then_some(causing)
}

/// `resolveMobResponsibleForDamage` and `resolvePlayerResponsibleForDamage`: the responsible
/// mob becomes `lastHurtByMob` (with the `tickCount` stamp); a player causing entity also
/// becomes `lastHurtByPlayer` for 100 ticks. The domain does not know a player's UUID here:
/// it is stored as 0 with the player's entity id, and the holder of the player port may fill
/// it.
/// `sourceEntity instanceof Wolf && wolf.isTame()`: `Some(None)` for a tame wolf with no
/// owner reference (the memory is cleared), `Some(Some(uuid))` for its owner, `None` for
/// every other causing entity.
pub fn tame_wolf_owner(world: &dyn BlockWorld, causing: EntityRef) -> Option<Option<u128>> {
    let EntityRef::Stored(id) = causing else {
        return None;
    };
    let wolf_type = crate::entity::types::type_id("minecraft:wolf")?;
    let entity = world.context_ref().entities.get(id)?;
    if entity.base.type_id != wolf_type {
        return None;
    }
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let super::species::Species::Wolf(data) = &mob.species else {
        return None;
    };
    data.tame.tame.then_some(data.tame.owner)
}

fn remember_attackers(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let responsible = responsible_mob(world, id, source);
    let Some(causing) = source.causing else {
        return;
    };
    // `resolvePlayerResponsibleForDamage`'s wolf arm, read before the victim is borrowed.
    let wolf_owner = tame_wolf_owner(world.as_dyn(), causing);
    let wolf_owner_player = wolf_owner.flatten().map(|uuid| {
        world
            .players()
            .iter()
            .find(|p| p.uuid == uuid)
            .map_or(0, |p| p.entity_id)
    });
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let stamp = entity.base.tick_count;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let Some(responsible) = responsible {
        mob.mob.last_hurt_by_mob = Some((responsible, stamp));
        mob.mob.last_hurt_by_mob_stamp = stamp;
    }
    if let EntityRef::Player(player) = causing {
        mob.mob.last_hurt_by_player = Some((0, player, LAST_HURT_BY_PLAYER_MEMORY));
        world.context().pending_hurt_by_player.insert(id);
    } else if let Some(owner) = wolf_owner {
        match owner {
            // The owner's UUID rides the tuple (its entity id when the owner is here).
            Some(uuid) => {
                mob.mob.last_hurt_by_player = Some((
                    uuid,
                    wolf_owner_player.unwrap_or(0),
                    LAST_HURT_BY_PLAYER_MEMORY,
                ));
            }
            None => mob.mob.last_hurt_by_player = None,
        }
    }
}

/// `setLastHurtByPlayer(player, 100)`: the memory time.
pub const LAST_HURT_BY_PLAYER_MEMORY: i32 = 100;

/// Whether the entity type `type_id` is in the entity type tag `tag`.
fn entity_type_tagged(type_id: i32, tag: &str) -> bool {
    let (Some(tag), Ok(id)) = (
        plank_data::tags::registry_tag("minecraft:entity_type", tag),
        u32::try_from(type_id),
    ) else {
        return false;
    };
    tag.contains(id)
}

fn type_of(world: &dyn BlockWorld, id: i32) -> i32 {
    world
        .context_ref()
        .entities
        .get(id)
        .map_or(-1, |e| e.base.type_id)
}

/// Translates the rules' events of the mob `id` into the entity outbox (see the module
/// documentation). With `hurt`, the pipeline's generic hurt sound is the mob's own: its
/// species sound and volume, a baby's pitch half a tone up, the ambient timer reset.
fn dispatch(world: &mut dyn BlockWorld, id: i32, events: Vec<LivingEvent>, hurt: bool) {
    static GENERIC_HURT: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    if events.is_empty() {
        return;
    }
    let generic_hurt = *GENERIC_HURT.get_or_init(|| sound_id("minecraft:entity.generic.hurt"));
    for event in events {
        let Some(out) = apply_event(
            world,
            id,
            &event,
            hurt && generic_hurt.is_some(),
            generic_hurt,
        ) else {
            continue;
        };
        world.context().events.entities.push(out);
    }
}

/// One rule event of the mob `id`: its change to the record, and the outbox event it becomes.
fn apply_event(
    world: &mut dyn BlockWorld,
    id: i32,
    event: &LivingEvent,
    hurt: bool,
    generic_hurt: Option<u32>,
) -> Option<EntityEvent> {
    if let LivingEvent::EffectUpdated { effect, .. } | LivingEvent::EffectRemoved { effect } =
        *event
    {
        let removed = matches!(event, LivingEvent::EffectRemoved { .. });
        return rider_effect(world, id, effect, removed);
    }
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    let (pos, silent, category) = (entity.base.pos, entity.base.silent, mob.sound_source());
    let type_id = entity.base.type_id;
    let (sound, volume, pitch) = match *event {
        LivingEvent::HealthChanged | LivingEvent::HealthSync => {
            if let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID") {
                entity.base.data.set_float(type_id, slot, mob.living.health);
            }
            return None;
        }
        LivingEvent::EntityEvent(event) | LivingEvent::OwnEntityEvent(event) => {
            return Some(EntityEvent::EntityEvent { id, event });
        }
        // M11a TK: the `damage_event` packet, before the hurt sound.
        LivingEvent::DamageEvent { ref source } => {
            return Some(EntityEvent::DamageEvent {
                id,
                source: source.clone(),
            });
        }
        LivingEvent::MotionChanged | LivingEvent::MotionToTrackers(_) => {
            entity.base.sync_velocity = true;
            return None;
        }
        LivingEvent::LevelSound {
            sound,
            source,
            pos,
            volume,
            pitch,
        } => {
            return Some(EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except: None,
            });
        }
        LivingEvent::DirectSound { .. } => return direct_sound(event, silent),
        LivingEvent::Sound {
            sound,
            volume,
            pitch,
            ..
        } if hurt && Some(sound) == generic_hurt => {
            mob.mob.body.ambient_sound_time = -super::sounds::ambient_interval(mob);
            let own = species_sound(mob, type_id, SoundKind::Hurt)?;
            let _ = volume;
            let pitch = if mob.is_baby() { pitch + 0.5 } else { pitch };
            (
                own,
                mob_sound_volume(mob, type_id),
                pitch * pitch_factor(type_id),
            )
        }
        LivingEvent::Sound {
            sound,
            volume,
            pitch,
            ..
        }
        | LivingEvent::SourcedSound {
            sound,
            volume,
            pitch,
            ..
        }
        | LivingEvent::OthersSound {
            sound,
            volume,
            pitch,
            ..
        } => (sound, volume, pitch),
        _ => return None,
    };
    (!silent).then_some(EntityEvent::Sound {
        sound,
        source: category,
        pos,
        volume,
        pitch,
        except: None,
    })
}

/// The effect packet the player passengers of the mob `id` get (the passengers that are
/// not stored records), if it has any.
fn rider_effect(
    world: &mut dyn BlockWorld,
    id: i32,
    effect: u32,
    removed: bool,
) -> Option<EntityEvent> {
    let entities = &world.context_ref().entities;
    let riders: Vec<i32> = entities
        .get(id)?
        .base
        .passenger_ids
        .iter()
        .copied()
        .filter(|rider| entities.get(*rider).is_none())
        .collect();
    let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id)?.kind else {
        return None;
    };
    // The snapshot is taken with or without riders, so later ones stay in step.
    let change = if removed {
        Err(effect)
    } else {
        // `sendEffectToPassengers` sends it without the blend bit.
        let mut wire = mob.living.effects.take_wire(effect)?;
        wire.blend = false;
        Ok(wire)
    };
    (!riders.is_empty()).then_some(EntityEvent::RiderEffect {
        vehicle: id,
        riders,
        change,
    })
}

/// `minecraft:sound_event` id of `name`.
fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

/// A [`LivingEvent::DirectSound`]: the event's category and position; a level-played sound
/// ignores silence (like [`LivingEvent::LevelSound`]), an entity-played one does not.
fn direct_sound(event: &LivingEvent, silent: bool) -> Option<EntityEvent> {
    let LivingEvent::DirectSound {
        sound,
        source,
        pos,
        volume,
        pitch,
        level_played,
        ..
    } = event
    else {
        return None;
    };
    (*level_played || !silent).then_some(EntityEvent::DirectSound {
        sound: sound.clone(),
        source: *source,
        pos: *pos,
        volume: *volume,
        pitch: *pitch,
        except: None,
    })
}

/// The mob's ambient, hurt or death sound: the species' own set
/// ([`super::kinds::sounds`]), else the type's probed sounds, else `LivingEntity`'s defaults
/// (no ambient sound, the generic hurt and death sounds).
pub fn species_sound(mob: &Mob, type_id: i32, kind: SoundKind) -> Option<u32> {
    // A scared armadillo and a sleeping villager have no ambient sound (no fallback either).
    if kind == SoundKind::Ambient
        && (super::kinds::armadillo::mutes_ambient(mob)
            || super::kinds::villager::mutes_ambient(mob))
    {
        return None;
    }
    let set = super::kinds::sounds(mob, type_id);
    let own = match kind {
        SoundKind::Ambient => set.ambient,
        SoundKind::Hurt => set.hurt,
        SoundKind::Death => set.death,
    };
    own.or_else(|| {
        let probed = plank_data::mob_data::mob_sounds(u16::try_from(type_id).ok()?)?;
        let name = match kind {
            SoundKind::Ambient => probed.ambient,
            SoundKind::Hurt => probed.hurt,
            SoundKind::Death => probed.death,
        }?;
        sound_id(name)
    })
    .or_else(|| match kind {
        SoundKind::Ambient => None,
        SoundKind::Hurt => sound_id("minecraft:entity.generic.hurt"),
        SoundKind::Death => sound_id("minecraft:entity.generic.death"),
    })
}

/// `getSoundVolume` of an adult of the type `type_id` (a cube's follows its size: see
/// [`mob_sound_volume`]). It also decides how far the sound is heard.
pub fn sound_volume(type_id: i32) -> f32 {
    let Some(name) = crate::entity::types::type_name(type_id) else {
        return 1.0;
    };
    match name.strip_prefix("minecraft:").unwrap_or(name) {
        // `AbstractHorse`.
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama"
        | "trader_llama" | "camel" | "camel_husk" => 0.8,
        // `AbstractCow`, `Wolf`, `Bee`, `Allay`.
        "cow" | "mooshroom" | "wolf" | "bee" | "allay" => 0.4,
        "squid" | "glow_squid" => super::kinds::squid::SOUND_VOLUME,
        "bat" => super::kinds::bat::SOUND_VOLUME,
        "happy_ghast" => 4.0,
        "warden" => super::kinds::warden::SOUND_VOLUME,
        "ghast" | "ender_dragon" => 5.0,
        _ => 1.0,
    }
}

/// `getSoundVolume` of a mob: a cube's `0.4 x size`, a baby happy ghast's 1, else
/// [`sound_volume`]'s.
#[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
pub fn mob_sound_volume(mob: &super::Mob, type_id: i32) -> f32 {
    if let Some(cube) = super::kinds::slime::data(&mob.species) {
        return 0.4 * cube.size as f32;
    }
    if mob.is_baby() && crate::entity::types::type_name(type_id) == Some("minecraft:happy_ghast") {
        return 1.0;
    }
    sound_volume(type_id)
}

/// The factor a species' `getVoicePitch` applies to the living one (the bat's 0.95).
pub fn pitch_factor(type_id: i32) -> f32 {
    if crate::entity::types::type_name(type_id) == Some("minecraft:bat") {
        super::kinds::bat::PITCH_FACTOR
    } else {
        1.0
    }
}

/// `getVoicePitch` from the entity random: `(a − b) × 0.2 + 1`, a baby `+ 1.5`.
pub fn voice_pitch(random: &mut JavaRandom, baby: bool) -> f32 {
    let spread = (random.next_float() - random.next_float()) * 0.2;
    if baby { spread + 1.5 } else { spread + 1.0 }
}

/// `getVoicePitch` of a living entity of the type `type_id`: the species' overrides first
/// (the happy ghast fixes one without drawing, a baby zombie villager centres at two), else
/// [`voice_pitch`] times the species factor.
pub fn voice_pitch_of(random: &mut JavaRandom, type_id: i32, baby: bool) -> f32 {
    match crate::entity::types::type_name(type_id).unwrap_or("") {
        // `HappyGhast.getVoicePitch`: one, babies included, no draw.
        "minecraft:happy_ghast" => 1.0,
        // `ZombieVillager.getVoicePitch`: a baby centred at two.
        "minecraft:zombie_villager" => {
            let spread = (random.next_float() - random.next_float()) * 0.2;
            if baby { spread + 2.0 } else { spread + 1.0 }
        }
        _ => voice_pitch(random, baby) * pitch_factor(type_id),
    }
}

#[cfg(test)]
#[path = "living_effect_tests.rs"]
mod effect_tests;
