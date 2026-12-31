//! The `Bucketable` seam (M11d design §3.6, SK-M): the default bucket data compound and its
//! load, shared by the fish (FI) and later the axolotl, tadpole and sulfur cube.
//!
//! `saveDefaultDataToBucketTag` writes only what differs from the defaults: `NoAI`,
//! `Silent`, `NoGravity`, `Glowing`, `Invulnerable` and `PersistenceRequired` when set, then
//! `Health`. `loadDefaultDataFromBucketTag` reads the same keys and clamps the health to the
//! maximum. The kind's own `BucketVariantTag` (a fish's size or pattern, an axolotl's
//! variant, a tadpole's age) and the `FromBucket` flag are the caller's: this module never
//! chooses a species.

use std::sync::Arc;

use plank_items::components::nbt::CustomData;
use plank_items::components::text::{Text, decode_component, text_to_nbt};
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::species::Species;
use super::{Mob, MobCtx};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::{Entity, EntityBase, EntityKind, RemovalReason};
use crate::hooks::{BucketEntity, Decision, ItemRef, UnleashReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
/// `saveDefaultDataToBucketTag(entity, player)`: the shared keys into `tag`, in the
/// source's order.
pub fn save_default_data(base: &EntityBase, mob: &Mob, tag: &mut Compound) {
    if mob.mob.no_ai {
        tag.insert("NoAI", true);
    }
    if base.silent {
        tag.insert("Silent", true);
    }
    if base.no_gravity {
        tag.insert("NoGravity", true);
    }
    if base.glowing {
        tag.insert("Glowing", true);
    }
    if base.invulnerable {
        tag.insert("Invulnerable", true);
    }
    if mob.mob.persistence_required {
        tag.insert("PersistenceRequired", true);
    }
    tag.insert("Health", mob.living.health);
}

/// `loadDefaultDataFromBucketTag(entity, tag)`: the shared keys of `tag` onto the entity's
/// base and the mob (a key that is absent keeps the current value; the health is clamped).
pub fn load_default_data(base: &mut EntityBase, mob: &mut Mob, tag: &Compound) {
    if let Some(value) = tag.boolean("NoAI") {
        mob.mob.no_ai = value;
    }
    if let Some(value) = tag.boolean("Silent") {
        base.silent = value;
    }
    if let Some(value) = tag.boolean("NoGravity") {
        base.no_gravity = value;
    }
    if let Some(value) = tag.boolean("Glowing") {
        base.glowing = value;
    }
    if let Some(value) = tag.boolean("Invulnerable") {
        base.invulnerable = value;
    }
    if tag.boolean("PersistenceRequired") == Some(true) {
        mob.mob.persistence_required = true;
    }
    if let Some(health) = tag.float("Health") {
        let max = mob.living.max_health();
        mob.living.health = health.clamp(0.0, max);
    }
}

// =============================================================================================
// The bucketable mobs (AX): the axolotl and the tadpole
// =============================================================================================

/// The bucket item of the axolotl or tadpole `species`, `None` for another.
pub fn mob_bucket_item(species: &Species) -> Option<&'static str> {
    match species {
        Species::Axolotl(_) => Some("minecraft:axolotl_bucket"),
        Species::Tadpole(_) => Some("minecraft:tadpole_bucket"),
        _ => None,
    }
}

/// The entity type of the axolotl or tadpole bucket `item`, `None` for another item.
pub fn mob_bucket_type(item: &str) -> Option<&'static str> {
    match item {
        "minecraft:axolotl_bucket" => Some("minecraft:axolotl"),
        "minecraft:tadpole_bucket" => Some("minecraft:tadpole"),
        _ => None,
    }
}

/// The pickup sound of the bucket `item` (`getPickupSound`).
pub fn mob_pickup_sound(item: &str) -> Option<&'static str> {
    match item {
        "minecraft:axolotl_bucket" => Some("minecraft:item.bucket.fill_axolotl"),
        "minecraft:tadpole_bucket" => Some("minecraft:item.bucket.fill_tadpole"),
        _ => None,
    }
}

/// The empty sound of the bucket `item` (`MobBucketItem`'s empty sound).
pub fn mob_empty_sound(item: &str) -> Option<&'static str> {
    match item {
        "minecraft:axolotl_bucket" => Some("minecraft:item.bucket.empty_axolotl"),
        "minecraft:tadpole_bucket" => Some("minecraft:item.bucket.empty_tadpole"),
        _ => None,
    }
}

/// `Bucketable.bucketMobPickup` for the axolotl or tadpole in `cx`: `Pass` unless the hand
/// holds a water bucket and the mob is alive. The Paper `player.bucket_entity` event can
/// cancel it; the hand takes the bucket ([`super::held`]).
pub fn mob_bucket_pickup(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::kinds::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:water_bucket" || !cx.is_alive() {
        return InteractionResult::Pass;
    }
    let Some(entity) = cx.entity() else {
        return InteractionResult::Pass;
    };
    let Some(bucket) = mob_bucket_stack(entity) else {
        return InteractionResult::Pass;
    };
    let event = BucketEntity {
        player: super::kinds::cow::player_ref(cx, player),
        entity: cx.id,
        entity_type: crate::entity::types::type_name(cx.type_id()).unwrap_or(""),
        bucket: ItemRef {
            item: "minecraft:water_bucket",
            count: 1,
        },
        result: ItemRef {
            item: bucket.item().name(),
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.bucket_entity(scope, &event)),
        Decision::Cancel
    ) {
        cx.refuse_held_bucket();
        return InteractionResult::Fail;
    }
    if let Some(sound) = mob_pickup_sound(bucket.item().name()).and_then(super::sounds::sound_id) {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.fill_bucket_with_mob(bucket);
    // `Bucketable.bucketMobPickup`: the lead drops before the creature leaves.
    super::leash::drop_leash(cx.world, cx.id, true, UnleashReason::Unknown);
    super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
    InteractionResult::Success(SwingSource::Client)
}

/// `saveDefaultDataToBucketTag`'s name: the entity's custom name on its bucket.
pub(crate) fn name_bucket(stack: &mut ItemStack, entity: &Entity) {
    if let Some(custom) = &entity.base.custom_name
        && let Ok(text) = decode_component(&NbtOps, custom, 0)
    {
        stack.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::Component(text))),
        );
    }
}

/// `getBucketItemStack` filled by `saveToBucketTag` for the axolotl or tadpole `entity`: the
/// bucket with the custom name, the default data (and the tadpole's own age) and the
/// axolotl's variant component.
pub fn mob_bucket_stack(entity: &Entity) -> Option<ItemStack> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let name = mob_bucket_item(&mob.species)?;
    let mut stack = ItemStack::of(ItemId::from_name(name)?, 1);
    name_bucket(&mut stack, entity);
    let mut tag = Compound::new();
    save_default_data(&entity.base, mob, &mut tag);
    if let Species::Tadpole(tadpole) = &mob.species {
        tag.insert("Age", tadpole.age);
    }
    // `Axolotl.saveToBucketTag`: the age, the age lock and the hunting cooldown left.
    if matches!(&mob.species, Species::Axolotl(_)) {
        if let Some(ageable) = &mob.mob.ageable {
            tag.insert("Age", ageable.age);
            tag.insert("AgeLocked", ageable.age_locked);
        }
        if let Some(ttl) =
            brain_memories(mob).and_then(|memories| memories.ttl(MemoryId::HasHuntingCooldown))
        {
            tag.insert("HuntingCooldown", ttl);
        }
    }
    stack.set(
        ComponentType::BUCKET_ENTITY_DATA,
        ComponentValue::Nbt(Arc::new(CustomData(tag))),
    );
    if let Species::Axolotl(data) = &mob.species {
        stack.set(
            ComponentType::AXOLOTL_VARIANT,
            ComponentValue::Enum(u8::try_from(data.variant as usize).unwrap_or(0)),
        );
    }
    Some(stack)
}

/// The bucket `stack`'s custom name on the new creature `entity`, shown at once.
pub(crate) fn load_bucket_name(entity: &mut Entity, stack: &ItemStack) {
    if let Some(ComponentValue::Text(name)) = stack.get(ComponentType::CUSTOM_NAME)
        && let Ok(tag) = text_to_nbt(name)
    {
        entity.base.custom_name = Some(tag);
        crate::entity::data::sync_loaded_name(&mut entity.base);
    }
}

/// The bucket `stack`'s custom name and components on the new axolotl or tadpole `entity`
/// (emptying a bucket): the default data, the variant (axolotl) or age (tadpole), and the
/// bucket flag.
pub fn load_mob_from_bucket(entity: &mut Entity, stack: &ItemStack) {
    load_bucket_name(entity, stack);
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if mob_bucket_item(&mob.species).is_none() {
        return;
    }
    match &mut mob.species {
        Species::Axolotl(data) => {
            if let Some(ComponentValue::Enum(variant)) = stack.get(ComponentType::AXOLOTL_VARIANT) {
                data.variant = plank_items::components::scalar::AxolotlVariant::from_index(
                    usize::from(*variant),
                )
                .unwrap_or(plank_items::components::scalar::AxolotlVariant::Lucy);
            }
            data.from_bucket = true;
        }
        Species::Tadpole(_) => {}
        _ => return,
    }
    if let Some(ComponentValue::Nbt(data)) = stack.get(ComponentType::BUCKET_ENTITY_DATA) {
        load_default_data(&mut entity.base, mob, &data.0);
        if let Species::Tadpole(tadpole) = &mut mob.species
            && let Some(age) = data.0.int("Age")
        {
            tadpole.age = age;
        }
        // `Axolotl.loadFromBucketTag`: the age and lock, then the hunting cooldown memory.
        if matches!(&mob.species, Species::Axolotl(_)) {
            if let Some(ageable) = mob.mob.ageable.as_mut() {
                ageable.age = data.0.int("Age").unwrap_or(0);
                ageable.age_locked = data.0.boolean("AgeLocked").unwrap_or(false);
            }
            if let Some(memories) = brain_memories_mut(mob) {
                match data.0.long("HuntingCooldown") {
                    Some(ttl) => memories.set_with_expiry(
                        MemoryId::HasHuntingCooldown,
                        MemoryValue::Bool(true),
                        ttl,
                    ),
                    None => memories.erase(MemoryId::HasHuntingCooldown),
                }
            }
        }
    }
}

/// The brain memories of `mob`, when it has a brain.
fn brain_memories(mob: &Mob) -> Option<&Memories> {
    mob.ai
        .as_deref()?
        .brain
        .as_deref()
        .map(|brain| &brain.memories)
}

/// The brain memories of `mob`, mutable, when it has a brain.
fn brain_memories_mut(mob: &mut Mob) -> Option<&mut Memories> {
    mob.ai
        .as_deref_mut()?
        .brain
        .as_deref_mut()
        .map(|brain| &mut brain.memories)
}

/// `MobBucketItem.spawn` of the axolotl or tadpole bucket `stack` at `pos`: the constructor,
/// the yaw from `L`, `finalizeSpawn(BUCKET)` with no group (no draws), the bucket's data, the
/// `entity.spawn` hook with reason `BUCKET`, then the ambient sound. `None` when nothing was
/// added.
pub fn spawn_mob_from_bucket(
    world: &mut dyn BlockWorld,
    stack: &ItemStack,
    pos: BlockPos,
) -> Option<i32> {
    let type_id = crate::entity::types::type_id(mob_bucket_type(stack.item().name())?)?;
    let top = crate::blocks::support::collision_shape(world.state(pos))
        .iter()
        .map(|aabb| aabb[4])
        .fold(0.0_f64, f64::max)
        .min(1.0);
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + top,
        f64::from(pos.z) + 0.5,
    );
    let mut entity = super::spawn::create(world, type_id, at);
    let yaw = crate::entity::ai::control::wrap_degrees(world.context().random.next_float() * 360.0);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    let reason = crate::hooks::SpawnReason::Bucket;
    super::spawn::finalize_spawn(
        world,
        &mut entity,
        reason,
        &mut super::spawn::SpawnGroupData::default(),
    );
    load_mob_from_bucket(&mut entity, stack);
    if let EntityKind::Mob(mob) = &entity.kind {
        let (width, height, _) =
            super::scaled_dimensions(type_id, &mob.species, false, super::scale_of(mob));
        entity.base.width = width;
        entity.base.height = height;
    }
    super::spawn::sync_data(&mut entity);
    let id = super::spawn::add_mob(world, entity, reason)?;
    super::spawn::play_ambient_sound(world, id);
    Some(id)
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::EntityKind;
    use crate::world::memory::MemoryWorld;

    fn fish(world: &mut MemoryWorld) -> crate::entity::Entity {
        let type_id = crate::entity::types::type_id("minecraft:cod").unwrap();
        crate::entity::mob::spawn::create(world, type_id, Vec3::new(0.5, 64.0, 0.5))
    }

    #[test]
    fn m11d_seam_mob_bucket_default_data_round_trips() {
        let mut world = MemoryWorld::new();
        let mut entity = fish(&mut world);
        entity.base.silent = true;
        entity.base.no_gravity = true;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a cod is a mob");
        };
        mob.mob.no_ai = true;
        mob.mob.persistence_required = true;
        mob.living.health = 2.0;
        let mut tag = Compound::new();
        save_default_data(&entity.base, mob, &mut tag);
        let keys: Vec<&str> = tag.iter().map(|(key, _)| key).collect();
        assert_eq!(
            keys,
            [
                "NoAI",
                "Silent",
                "NoGravity",
                "PersistenceRequired",
                "Health"
            ]
        );

        let mut loaded = fish(&mut world);
        let EntityKind::Mob(loaded_mob) = &mut loaded.kind else {
            panic!("a cod is a mob");
        };
        load_default_data(&mut loaded.base, loaded_mob, &tag);
        assert!(loaded.base.silent && loaded.base.no_gravity);
        assert!(!loaded.base.glowing, "an absent key keeps the default");
        assert!(loaded_mob.mob.no_ai && loaded_mob.mob.persistence_required);
        assert_eq!(loaded_mob.living.health, 2.0);
    }

    #[test]
    fn m11d_seam_mob_bucket_health_is_clamped() {
        let mut world = MemoryWorld::new();
        let mut entity = fish(&mut world);
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a cod is a mob");
        };
        let tag = Compound::new().with("Health", 1000.0_f32);
        load_default_data(&mut entity.base, mob, &tag);
        assert_eq!(mob.living.health, mob.living.max_health());
    }

    #[test]
    fn a_name_from_a_bucket_is_shown_at_once() {
        let mut world = MemoryWorld::new();
        for kind in ["salmon", "axolotl", "tadpole", "sulfur_cube"] {
            let type_id = crate::entity::types::type_id(&format!("minecraft:{kind}")).unwrap();
            let at = Vec3::new(0.5, 64.0, 0.5);
            let mut named = crate::entity::mob::spawn::create(&mut world, type_id, at);
            named.base.custom_name = Some(plank_nbt::Tag::String("Nemo".into()));
            let item = plank_items::ItemId::from_name(&format!("minecraft:{kind}_bucket")).unwrap();
            let mut stack = ItemStack::of(item, 1);
            name_bucket(&mut stack, &named);
            let mut fresh = crate::entity::mob::spawn::create(&mut world, type_id, at);
            let slot = crate::entity::data::index(type_id, "DATA_CUSTOM_NAME").unwrap();
            assert!(fresh.base.data.get(slot).is_none(), "control: {kind}");
            if kind == "salmon" {
                crate::entity::mob::kinds::fish::load_from_bucket(&mut fresh, &stack);
            } else if kind == "sulfur_cube" {
                crate::entity::mob::kinds::sulfur_cube::load_from_bucket(&mut fresh, &stack);
            } else {
                load_mob_from_bucket(&mut fresh, &stack);
            }
            assert!(fresh.base.data.get(slot).is_some(), "{kind}");
        }
    }
}
