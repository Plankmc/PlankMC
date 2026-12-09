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
//! from the level random (`L.nextInt(size)`, even for one type); a bolt is created at the
//! block's bottom centre, its `cause` is the item's owner when that is a player, Paper's
//! `strikeLightning` adds it with cause `TRIDENT` for a trident (`ENCHANTMENT` otherwise), and
//! it moves to the exact position (`snapTo`). Other summoned types are not modelled (vanilla's
//! data summons only bolts). `play_sound` plays in the affected entity's category unless it is
//! silent. Teams are not modelled (`join_team`).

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
            let mut random = world_ref.context_ref().entity_random.clone();
            let met = requirements_met(effect.requirements.as_ref(), &ctx, &mut random);
            let target = match effect.affected {
                PostAttackTarget::Attacker => Some((attacker, attacker_facts.pos)),
                PostAttackTarget::DamagingEntity => {
                    direct_facts.as_ref().map(|f| (f.entity, f.pos))
                }
                PostAttackTarget::Victim => Some((victim, victim_facts.pos)),
            };
            world.context().entity_random = random;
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
            let mut random = world_ref.context_ref().entity_random.clone();
            let met = requirements_met(entry.requirements.as_ref(), &ctx, &mut random);
            world.context().entity_random = random;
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

/// `SummonEntityEffect.apply` (see the module documentation).
fn summon(world: &mut dyn BlockWorld, effect: &SummonEntity, item: &Use<'_>) {
    let at = block_containing(item.position);
    if !in_spawnable_bounds(at) || effect.entities.is_empty() {
        return;
    }
    let size = i32::try_from(effect.entities.len()).unwrap_or(i32::MAX);
    let index = world.context().random.next_int_bounded(size);
    let Some(kind) = effect.entities.get(usize::try_from(index).unwrap_or(0)) else {
        return;
    };
    if kind != "minecraft:lightning_bolt" {
        return;
    }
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
    let Some(bolt) = crate::entity::lightning::strike(world, bottom, false, player, cause) else {
        return;
    };
    if let Some(entity) = world.context().entities.get_mut(bolt) {
        entity.base.pos = item.position;
        entity.base.old_pos = item.position;
    }
    world.context().entities.moved(bolt);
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
