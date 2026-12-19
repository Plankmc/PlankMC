//! The living entities a splash potion or an area effect cloud reaches (`getEntitiesOfClass`
//! of `LivingEntity`, then `isAffectedByPotions`): players and stored mobs alike. Armor stands
//! are never reached (they are not mobs here) and neither are spectators or dead ones.
//!
//! A splash potion keeps its targets in a `HashMap` keyed by the entity's `hashCode`, which is
//! its UUID's, so Paper applies them in that map's iteration order, not in the order of the
//! query: [`java_hash_order`] reproduces it. The same holds for the entities a water bottle
//! puts out or rehydrates (hash sets); the ones it hurts are copied by Paper into an
//! unmodifiable set whose order differs from one JVM start to the next, so no order is
//! Paper's there and Plank uses the same hash order. A cloud collects its victims in a list and keeps
//! the query order.

use plank_types::Vec3;

use super::events::EntityEvent;
use super::index::IndexEntry;
use super::mob::mob_facts;
use super::players::{PlayerChange, PlayerPort};
use super::{EntityKind, EntityRef, projectile};
use crate::living::damage::DamageSource;
use crate::living::effects::{self, MobEffectInstance};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// A living entity a potion may reach.
#[derive(Debug, Clone, Copy)]
pub struct PotionTarget {
    /// The entity.
    pub entity: EntityRef,
    /// Its UUID (the `HashMap` key's hash).
    pub uuid: u128,
    /// Its box.
    pub bounding_box: [f64; 6],
    /// Its feet.
    pub feet: Vec3,
    /// Its `minecraft:entity_type` key.
    pub entity_type: &'static str,
}

/// The living entities (players and mobs, no spectators, none dead) whose box meets `area`,
/// in query order.
pub fn targets_in(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    area: &[f64; 6],
) -> Vec<PotionTarget> {
    let mut out = Vec::new();
    world.context_ref().entities.query_each_of(
        area,
        |_, _| true,
        |entry, record| match (entry, record) {
            (IndexEntry::Player(id), _) => {
                if let Some(living) = players.living(id)
                    && living.alive
                    && !living.spectator
                {
                    out.push(PotionTarget {
                        entity: EntityRef::Player(id),
                        uuid: living.uuid,
                        bounding_box: living.bounding_box,
                        feet: living.feet,
                        entity_type: "minecraft:player",
                    });
                }
            }
            (IndexEntry::Entity(_), Some(entity)) => {
                if let Some(facts) = mob_facts(entity)
                    && facts.alive
                    && let Some(name) = super::types::type_name(facts.type_id)
                {
                    out.push(PotionTarget {
                        entity: facts.entity,
                        uuid: entity.base.uuid,
                        bounding_box: facts.bounding_box,
                        feet: facts.pos,
                        entity_type: name,
                    });
                }
            }
            _ => {}
        },
    );
    out
}

/// A living entity a water bottle may reach: burning (to put out), water-sensitive (to hurt)
/// or an axolotl (to rehydrate): `WATER_SENSITIVE_OR_ON_FIRE` plus the axolotls.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts the predicate reads"
)]
pub struct WaterCandidate {
    /// The entity.
    pub entity: EntityRef,
    /// Its UUID (the hash key).
    pub uuid: u128,
    /// Its feet.
    pub feet: Vec3,
    /// Burning (`isOnFire`).
    pub on_fire: bool,
    /// `isAlive`.
    pub alive: bool,
    /// `isSensitiveToWater`: the enderman, the blaze, the strider and the snow golem.
    pub sensitive: bool,
    /// An axolotl.
    pub axolotl: bool,
    /// The sound category of the entity (`getSoundSource`).
    pub source: SoundSource,
}

/// The mobs (players are the caller's) in `area` that are burning, water-sensitive or
/// axolotls, in query order.
pub fn water_candidate_mobs(world: &dyn BlockWorld, area: &[f64; 6]) -> Vec<WaterCandidate> {
    let mut out = Vec::new();
    world.context_ref().entities.query_each_of(
        area,
        |_, player| !player,
        |_, record| {
            let Some(entity) = record else {
                return;
            };
            let (Some(facts), EntityKind::Mob(mob)) = (mob_facts(entity), &entity.kind) else {
                return;
            };
            let name = super::types::type_name(facts.type_id).unwrap_or_default();
            let sensitive = matches!(
                name,
                "minecraft:enderman"
                    | "minecraft:blaze"
                    | "minecraft:strider"
                    | "minecraft:snow_golem"
            );
            let axolotl = name == "minecraft:axolotl";
            // `Entity.isOnFire`: never for a fire-immune type; the blaze answers its charged flag.
            let fire_immune =
                super::types::info(entity.base.type_id).is_some_and(|i| i.fire_immune);
            let on_fire = if name == "minecraft:blaze" {
                super::mob::kinds::blaze::is_charged(entity)
            } else {
                !fire_immune && entity.base.remaining_fire_ticks > 0
            };
            if sensitive || on_fire || axolotl {
                out.push(WaterCandidate {
                    entity: facts.entity,
                    uuid: entity.base.uuid,
                    feet: facts.pos,
                    on_fire,
                    alive: facts.alive,
                    sensitive,
                    axolotl,
                    source: mob.sound_source(),
                });
            }
        },
    );
    out
}

/// `Entity.extinguishFire` of a stored mob: the burning sound when it burns (`volume 0.7`,
/// pitch `1.6 + (r1 − r2) × 0.4`), then `clearFire`. 26.4 gates the sound on silence and the
/// 20-tick cooldown (the fire clears either way; 26.3 plays even when silent).
pub fn extinguish_stored(world: &mut dyn BlockWorld, candidate: &WaterCandidate) {
    let EntityRef::Stored(id) = candidate.entity else {
        return;
    };
    if candidate.on_fire {
        let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
        let play = {
            let Some(entity) = world.context().entities.get_mut(id) else {
                return;
            };
            if in_26_4 {
                if entity.base.extinguish_sound_cooldown > 0 {
                    false
                } else {
                    entity.base.extinguish_sound_cooldown = 20;
                    !entity.base.silent
                }
            } else {
                true
            }
        };
        if play {
            let random = &mut world.context().entity_random;
            let first = random.next_float();
            let second = random.next_float();
            let pitch = 1.6 + (first - second) * 0.4;
            if let Some(sound) =
                crate::blocks::sign::sound_id("minecraft:entity.generic.extinguish_fire")
            {
                world.context().events.entities.push(EntityEvent::Sound {
                    sound,
                    source: candidate.source,
                    pos: candidate.feet,
                    volume: 0.7,
                    pitch,
                    except: None,
                });
            }
        }
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.remaining_fire_ticks = entity.base.remaining_fire_ticks.min(0);
    }
}

/// `Axolotl.rehydrate`: 1800 ticks of air, up to the maximum.
pub fn rehydrate(world: &mut dyn BlockWorld, id: i32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.air = (entity.base.air + 1800).min(super::mob::kinds::axolotl::MAX_AIR);
    }
}

/// The order a `java.util.HashMap` iterates items keyed by entities with these UUIDs, inserted
/// in the order given: by bucket (`hash ^ (hash >>> 16)` modulo the table size, which starts
/// at 16 and doubles while the load passes 0.75), insertion order inside a bucket.
pub fn java_hash_order<T>(mut items: Vec<(u128, T)>) -> Vec<T> {
    let mut capacity = 16usize;
    while items.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    let bucket = |uuid: u128| {
        // `UUID.hashCode`: the two halves xored, then the two words of that xored.
        let hilo = (uuid >> 64) ^ (uuid & u128::from(u64::MAX));
        let hash = u32::try_from((hilo >> 32) & u128::from(u32::MAX)).unwrap_or(0)
            ^ u32::try_from(hilo & u128::from(u32::MAX)).unwrap_or(0);
        let spread = hash ^ (hash >> 16);
        spread as usize & (capacity - 1)
    };
    items.sort_by_key(|(uuid, _)| bucket(*uuid));
    items.into_iter().map(|(_, item)| item).collect()
}

/// `LivingEntity.canBeAffected` for a target.
pub fn can_be_affected(target: &PotionTarget, effect: u32) -> bool {
    effects::can_be_affected(target.entity_type, effect)
}

/// `indirectMagic(direct, owner)`.
pub fn indirect_magic(direct: EntityRef, owner: Option<EntityRef>) -> DamageSource {
    DamageSource {
        kind: "minecraft:indirect_magic".to_owned(),
        direct: Some(direct),
        causing: owner,
        position: None,
    }
}

/// `target.addEffect(effect, source)`.
pub fn add_effect(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: &PotionTarget,
    effect: MobEffectInstance,
    source: EntityRef,
) {
    match target.entity {
        EntityRef::Player(id) => {
            let change = PlayerChange::AddEffect {
                effect,
                source: Some(source),
            };
            players.apply(world, id, change);
        }
        EntityRef::Stored(id) => {
            super::mob::living::with_living(world, id, |state, ctx| {
                effects::add_effect(state, ctx, effect);
            });
        }
    }
}

/// `MobEffect.applyInstantaneousEffect(level, direct, owner, target, amplifier, scale)`.
/// A player gets the effect through `PlayerChange::InstantEffect`, which carries the direct
/// entity and the owner on: harm is `indirect_magic` from the potion or cloud with the owner as
/// the cause, so pvp and team rules apply and the death message names the owner. A mob is hurt
/// by the same source (the owner gets the kill), healed, or, for the undead, the other way
/// round.
#[allow(clippy::too_many_arguments, reason = "vanilla's signature")]
pub fn instant_effect(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: &PotionTarget,
    effect: u32,
    amplifier: i32,
    scale: f64,
    direct: EntityRef,
    owner: Option<EntityRef>,
) {
    match target.entity {
        EntityRef::Player(id) => {
            let change = PlayerChange::InstantEffect {
                effect,
                amplifier,
                scale,
                source: Some(direct),
                owner,
            };
            players.apply(world, id, change);
        }
        EntityRef::Stored(id) => {
            let source = indirect_magic(direct, owner);
            effects::behaviour::apply_instant_stored(world, id, effect, amplifier, scale, &source);
        }
    }
}

/// The owner of the potion or cloud entity `id`, from the owner UUID it stored.
pub fn resolve_owner(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    uuid: Option<u128>,
) -> Option<EntityRef> {
    projectile::resolve_uuid(world, players, uuid?)
}

#[cfg(test)]
mod tests;
