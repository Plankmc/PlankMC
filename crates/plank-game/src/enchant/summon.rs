//! The `summon_entity` enchantment effect (M11c1 LT): Channeling's bolt.
//!
//! Channeling has two effect lists, both `summon_entity` of `minecraft:lightning_bolt` then
//! `play_sound` of `item.trident.thunder` (volume 5, pitch 1):
//!
//! * **`post_attack`** ([`post_attack`], `doPostAttackEffectsWithItemSource` with the weapon,
//!   enchanted by the attacker, affecting the victim): a trident that hurt its victim during a
//!   thunderstorm while the victim sees the sky;
//! * **`hit_block`** ([`hit_block`], `AbstractArrow.hitBlockEnchantmentEffects`): a trident that
//!   hit a lightning rod that sees the sky during a thunderstorm, at the hit position clamped
//!   inside the block.
//!
//! The requirements are evaluated with the level (the weather and the sky checks). Only effect
//! lists that summon something are run here (the other post-attack effects keep their own
//! evaluations). `summon_entity`: inside the spawnable bounds, the type is drawn
//! from the level random (`L.nextInt(size)`, even for one type; a `#tag` entry draws over
//! the tag's members) and spawned through the entity factory at the block's bottom centre
//! (`EntityType.spawn` with reason `TRIGGERED`: a mob is finalized and plays its ambient
//! sound, a bolt goes through Paper's `strikeLightning` with cause `TRIDENT` for a trident
//! and `ENCHANTMENT` otherwise and its `cause` is the item's owner when that is a player),
//! then it moves to the exact position (`snapTo`). A type Plank does not simulate summons
//! nothing. `play_sound` plays in the affected entity's category unless it is silent.
//! Teams are not modelled (`join_team`).

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use super::condition::{EffectContext, EntityFacts, block_containing, requirements_met};
use super::effects::{EntityEffect, PostAttackTarget, SoundEffect, SummonEntity};
use super::item_enchantments;
use super::location::facts_from_world;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::LightningCause;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

/// Whether an effect tree summons something.
fn summons(effect: &EntityEffect) -> bool {
    match effect {
        EntityEffect::AllOf(effects) => effects.iter().any(summons),
        EntityEffect::SummonEntity(_) => true,
        _ => false,
    }
}

/// What applying an effect tree needs.
struct Use<'a> {
    weapon: &'a ItemStack,
    owner: Option<EntityRef>,
    entity: EntityRef,
    level: i32,
    position: Vec3,
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource`'s weapon part for the summoning
/// effects (see the module documentation): `victim` was hurt by `source` with `weapon`.
pub fn post_attack(
    world: &mut dyn BlockWorld,
    weapon: &ItemStack,
    victim: EntityRef,
    source: &DamageSource,
) {
    let Some(attacker) = source.causing else {
        return;
    };
    if weapon.is_empty() {
        return;
    }
    for (enchantment, level) in item_enchantments(weapon) {
        if !enchantment.matching_slot(EquipmentSlot::Mainhand) {
            continue;
        }
        for effect in &enchantment.post_attack {
            if effect.enchanted != PostAttackTarget::Attacker || !summons(&effect.effect) {
                continue;
            }
            let world_ref = world.as_dyn();
            let facts = |entity: EntityRef| {
                facts_from_world(world_ref, entity).unwrap_or_else(|| EntityFacts::of_ref(entity))
            };
            let victim_facts = facts(victim);
            let attacker_facts = facts(attacker);
            let direct_facts = source.direct.map(facts);
            let ctx = EffectContext {
                world: Some(world_ref),
                ..EffectContext::damage(
                    level,
                    Some(&victim_facts),
                    source,
                    Some(&attacker_facts),
                    direct_facts.as_ref(),
                )
            };
            // The requirements draw from the level random.
            let mut level_random = world_ref.context_ref().random.clone();
            let met = requirements_met(
                effect.requirements.as_ref(),
                &ctx,
                &mut super::value::SourceRandom(&mut level_random),
            );
            let target = match effect.affected {
                PostAttackTarget::Attacker => Some((attacker, attacker_facts.pos)),
                PostAttackTarget::DamagingEntity => {
                    direct_facts.as_ref().map(|f| (f.entity, f.pos))
                }
                PostAttackTarget::Victim => Some((victim, victim_facts.pos)),
            };
            world.context().random = level_random;
            let (true, Some((entity, position))) = (met, target) else {
                continue;
            };
            let item = Use {
                weapon,
                owner: Some(attacker),
                entity,
                level,
                position,
            };
            apply(world, &effect.effect, &item);
        }
    }
}

/// `AbstractArrow.hitBlockEnchantmentEffects` for the summoning effects: the projectile
/// `projectile` (owned by `owner`, a living entity) fired from `weapon` hit the block at `pos`
/// at `location`.
pub fn hit_block(
    world: &mut dyn BlockWorld,
    weapon: &ItemStack,
    owner: Option<EntityRef>,
    projectile: i32,
    pos: BlockPos,
    location: Vec3,
) {
    if weapon.is_empty() {
        return;
    }
    // `BlockPos.clampLocationWithin`.
    let clamp = |v: f64, block: i32| {
        let low = f64::from(block) + f64::from(1.0e-5_f32);
        let high = f64::from(block) + 1.0 - f64::from(1.0e-5_f32);
        v.clamp(low, high)
    };
    let position = Vec3::new(
        clamp(location.x, pos.x),
        clamp(location.y, pos.y),
        clamp(location.z, pos.z),
    );
    let entity = EntityRef::Stored(projectile);
    for (enchantment, level) in item_enchantments(weapon) {
        for entry in enchantment.entity_effects("hit_block") {
            if !summons(&entry.effect) {
                continue;
            }
            let world_ref = world.as_dyn();
            let facts =
                facts_from_world(world_ref, entity).unwrap_or_else(|| EntityFacts::of_ref(entity));
            let ctx = EffectContext {
                this: Some(&facts),
                origin: Some(position),
                world: Some(world_ref),
                ..EffectContext::new(level)
            };
            // The requirements draw from the level random.
            let mut level_random = world_ref.context_ref().random.clone();
            let met = requirements_met(
                entry.requirements.as_ref(),
                &ctx,
                &mut super::value::SourceRandom(&mut level_random),
            );
            world.context().random = level_random;
            if !met {
                continue;
            }
            let item = Use {
                weapon,
                owner,
                entity,
                level,
                position,
            };
            apply(world, &entry.effect, &item);
        }
    }
}

fn apply(world: &mut dyn BlockWorld, effect: &EntityEffect, item: &Use<'_>) {
    match effect {
        EntityEffect::AllOf(effects) => {
            for effect in effects {
                apply(world, effect, item);
            }
        }
        EntityEffect::SummonEntity(summon_entity) => summon(world, summon_entity, item),
        EntityEffect::PlaySound(sound) => play_sound(world, sound, item),
        _ => {}
    }
}

/// `Level.isInSpawnableBounds`.
fn in_spawnable_bounds(pos: BlockPos) -> bool {
    (-20_000_000..20_000_000).contains(&pos.y)
        && (-30_000_000..30_000_000).contains(&pos.x)
        && (-30_000_000..30_000_000).contains(&pos.z)
}

/// `snapTo(position, yRot, xRot)` after the spawn: the exact position, the rotation kept.
fn snap(world: &mut dyn BlockWorld, id: i32, position: Vec3) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.pos = position;
        entity.base.old_pos = position;
    }
    world.context().entities.moved(id);
}

/// `SummonEntityEffect.apply` (see the module documentation).
fn summon(world: &mut dyn BlockWorld, effect: &SummonEntity, item: &Use<'_>) {
    let at = block_containing(item.position);
    if !in_spawnable_bounds(at) {
        return;
    }
    // The holder set flattened: a `#tag` entry contributes its members in tag order.
    let mut pool: Vec<&str> = Vec::new();
    for entry in &effect.entities {
        match entry.strip_prefix('#') {
            Some(tag_name) => {
                if let Some(tag) = plank_data::tags::registry_tag("minecraft:entity_type", tag_name)
                {
                    for id in tag.ids {
                        if let Ok(id) = i32::try_from(*id)
                            && let Some(name) = crate::entity::types::type_name(id)
                        {
                            pool.push(name);
                        }
                    }
                }
            }
            None => pool.push(entry),
        }
    }
    if pool.is_empty() {
        return;
    }
    let size = i32::try_from(pool.len()).unwrap_or(i32::MAX);
    let index = world.context().random.next_int_bounded(size);
    let Some(kind) = pool.get(usize::try_from(index).unwrap_or(0)) else {
        return;
    };
    let kind = *kind;
    if kind == "minecraft:lightning_bolt" {
        let player = match item.owner {
            Some(EntityRef::Player(player)) => Some(player),
            _ => None,
        };
        let cause = if item.weapon.item().name() == "minecraft:trident" {
            LightningCause::Trident
        } else {
            LightningCause::Enchantment
        };
        let bottom = Vec3::new(
            f64::from(at.x) + 0.5,
            f64::from(at.y),
            f64::from(at.z) + 0.5,
        );
        if let Some(bolt) = crate::entity::lightning::strike(world, bottom, false, player, cause) {
            snap(world, bolt, item.position);
        }
        return;
    }
    let Some(type_id) = crate::entity::types::type_id(kind) else {
        return;
    };
    // A simulated mob through `EntityType.spawn` ([`crate::entity::mob::spawn::spawn_from_egg`]
    // with no move-down: created at the block centre, the level random's yaw, finalized for
    // `TRIGGERED`, added through the spawn hook, its ambient sound).
    let species = crate::entity::mob::species::Species::for_type(type_id);
    if species.has_runtime_codec() {
        if let Some(id) = crate::entity::mob::spawn::spawn_from_egg(
            world,
            type_id,
            at,
            false,
            false,
            crate::hooks::SpawnReason::Enchantment,
        ) {
            snap(world, id, item.position);
        }
        return;
    }
    // Any other simulated or static type through the entity factory's default record (the
    // one `/summon` without NBT builds): created at the block centre with the level
    // random's yaw, added, then snapped to the exact position.
    if let Some(id) = spawn_default(world, kind, type_id, at) {
        snap(world, id, item.position);
    }
}

/// The default record of type `kind` at the centre of `at`, added to the store: the codec
/// record of a minimal document (`id` and `Pos`), or a static record kept as stored. Its
/// id. `None` for a type Plank does not simulate (a player included: its factory is null).
fn spawn_default(
    world: &mut dyn BlockWorld,
    kind: &str,
    type_id: i32,
    at: BlockPos,
) -> Option<i32> {
    use plank_nbt::{Compound, Tag};

    let centre = Vec3::new(
        f64::from(at.x) + 0.5,
        f64::from(at.y),
        f64::from(at.z) + 0.5,
    );
    let mut tag = Compound::new();
    tag.insert("id", Tag::String(kind.to_owned()));
    tag.insert(
        "Pos",
        Tag::List(vec![
            Tag::Double(centre.x),
            Tag::Double(centre.y),
            Tag::Double(centre.z),
        ]),
    );
    let yaw = crate::entity::ai::control::wrap_degrees(world.context().random.next_float() * 360.0);
    let mut entity = match crate::entity::nbt::decode_with(&tag, &mut world.context().entity_random)
    {
        crate::entity::nbt::Decoded::Record(record) => *record,
        crate::entity::nbt::Decoded::Opaque(raw) => {
            let info = plank_data::entities::entity_type_named(kind)?;
            crate::entity::static_entity::StaticKind::of_class(info.class)?;
            let dims = crate::entity::types::info(type_id)?;
            let base =
                crate::entity::EntityBase::new(0, 0, type_id, centre, dims.width, dims.height);
            crate::entity::Entity {
                base,
                kind: crate::entity::EntityKind::Static(
                    crate::entity::static_entity::StaticEntity { raw },
                ),
            }
        }
    };
    entity.base.id = world.context().entity_ids.next();
    if entity.base.uuid == 0 {
        entity.base.uuid = crate::util::uuid::insecure_uuid(&mut world.context().entity_random);
        if let crate::entity::EntityKind::Static(stored) = &mut entity.kind {
            stored
                .raw
                .insert("UUID", crate::entity::item::uuid_tag(entity.base.uuid));
        }
    }
    entity.base.pos = centre;
    entity.base.old_pos = centre;
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    Some(crate::entity::add_fresh_entity(world, entity))
}

/// `PlaySoundEffect.apply`: the sound at the position in the affected entity's category,
/// unless it is silent.
fn play_sound(world: &mut dyn BlockWorld, sound: &SoundEffect, item: &Use<'_>) {
    let (silent, source) = match item.entity {
        EntityRef::Player(_) => (false, SoundSource::Players),
        EntityRef::Stored(id) => match world.context_ref().entities.get(id) {
            Some(entity) => (
                entity.base.silent,
                match &entity.kind {
                    EntityKind::Mob(mob) => mob.sound_source(),
                    _ => SoundSource::Neutral,
                },
            ),
            None => return,
        },
    };
    if silent || sound.sounds.is_empty() {
        return;
    }
    let index = usize::try_from(item.level - 1)
        .unwrap_or(0)
        .min(sound.sounds.len() - 1);
    let mut random = world.context_ref().entity_random.clone();
    let volume = sound.volume.sample(&mut random);
    let pitch = sound.pitch.sample(&mut random);
    world.context().entity_random = random;
    let Some(id) = plank_items::registry::id_of("minecraft:sound_event", &sound.sounds[index])
    else {
        return;
    };
    let p = item.position;
    world.context().events.push(WorldEvent::Sound {
        sound: id,
        source,
        pos: [p.x, p.y, p.z],
        volume,
        pitch,
        except: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn summoned(world: &MemoryWorld, type_id: i32) -> Vec<(i32, Vec3)> {
        world
            .context_ref()
            .entities
            .iter()
            .filter(|e| e.base.type_id == type_id)
            .map(|e| (e.base.id, e.base.pos))
            .collect()
    }

    /// `summon_entity` of a mob type: spawned through the entity factory (finalized for
    /// `TRIGGERED`, added, ambient sound) at the block centre, then snapped to the exact
    /// position. The type is drawn from the level random even for a two-type set.
    #[test]
    fn summon_entity_spawns_a_mob_through_the_factory() {
        let mut world = MemoryWorld::new();
        world.seed_randoms(7, 11, 0);
        // The level random draws the type first (index into the set).
        let mut twin = crate::loot::random::LegacyRandom::new(11);
        let index = twin.next_int_bounded(2);
        let names = ["minecraft:cow", "minecraft:zombie"];
        let position = Vec3::new(0.25, 64.5, 0.75);
        let item = Use {
            weapon: &ItemStack::EMPTY,
            owner: None,
            entity: EntityRef::Stored(9),
            level: 1,
            position,
        };
        let effect = EntityEffect::SummonEntity(SummonEntity {
            entities: names.iter().map(|s| (*s).to_owned()).collect(),
            join_team: false,
        });
        apply(&mut world, &effect, &item);
        let type_id =
            crate::entity::types::type_id(names[usize::try_from(index).unwrap()]).unwrap();
        let found = summoned(&world, type_id);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, position);
        let entity = world.context_ref().entities.get(found[0].0).unwrap();
        assert!(matches!(entity.kind, EntityKind::Mob(_)));
        // The other type was not summoned.
        let other =
            crate::entity::types::type_id(names[1 - usize::try_from(index).unwrap()]).unwrap();
        assert!(summoned(&world, other).is_empty());
    }

    /// `summon_entity` of a non-mob, non-lightning type: the default record is created
    /// through the entity factory and snapped to the exact position.
    #[test]
    fn summon_entity_spawns_a_primed_tnt() {
        let mut world = MemoryWorld::new();
        let position = Vec3::new(1.5, 64.25, -0.5);
        let item = Use {
            weapon: &ItemStack::EMPTY,
            owner: None,
            entity: EntityRef::Stored(9),
            level: 1,
            position,
        };
        let effect = EntityEffect::SummonEntity(SummonEntity {
            entities: vec!["minecraft:tnt".to_owned()],
            join_team: false,
        });
        apply(&mut world, &effect, &item);
        let type_id = crate::entity::types::type_id("minecraft:tnt").unwrap();
        let found = summoned(&world, type_id);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, position);
        let entity = world.context_ref().entities.get(found[0].0).unwrap();
        assert!(matches!(entity.kind, EntityKind::PrimedTnt(_)));
    }
}
