//! `minecraft:ominous_item_spawner` (v1.0 gaps): the entity an ominous trial spawner places
//! above a mob or player, which after a delay shoots out or drops the ominous item it holds.
//!
//! **Fields**: `item` (`item`, a synched item stack) and `spawn_item_after_ticks` (a long,
//! saved). `create` draws the delay from the level random (60 to 120 inclusive) and sets the
//! item; the entity has no physics, no gravity and no passengers.
//!
//! **Tick** ([`tick`]): at `spawn_item_after_ticks - 36` the about-to-spawn sound plays at the
//! block position whatever the item is; from `spawn_item_after_ticks` on [`spawn_item`] runs
//! (it does nothing for an empty item) and the entity is killed in every case (removal reason
//! `Killed`, then the `ENTITY_DIE` game event with the entity as its source). A summon without
//! data has a delay of 0, so it goes on its first tick.
//!
//! **Spawn** ([`spawn_item`]): a projectile item (arrow, potion, fire charge, wind charge,
//! ...) is shot straight down with its dispense configuration's power and uncertainty (the
//! item's override dispense event, if any, goes out first at the block position), owned by
//! this entity; any other item becomes an item entity at the position. Level event 3021
//! (data 1) and the entity-place game event follow, and the held item is cleared.
//!
//! Saved keys (`addAdditionalSaveData`): `item` (only when not empty) then
//! `spawn_item_after_ticks`.

use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::events::EntityEvent;
use super::{Entity, EntityBase, EntityKind, EntityRef};
use crate::entity::item::{self, SpawnSpec};
use crate::entity::types;
use crate::loot::random::RandomSource;
use crate::redstone::dispense_projectile;
use crate::world::BlockWorld;

/// The saved keys the entity owns.
pub const KEYS: &[&str] = &["item", "spawn_item_after_ticks"];

/// The smallest spawn delay (`SPAWN_ITEM_DELAY_MIN`).
pub const SPAWN_ITEM_DELAY_MIN: i32 = 60;
/// The largest spawn delay (`SPAWN_ITEM_DELAY_MAX`).
pub const SPAWN_ITEM_DELAY_MAX: i32 = 120;
/// Ticks before the spawn the about-to-spawn sound plays (`TICKS_BEFORE_ABOUT_TO_SPAWN_SOUND`).
pub const TICKS_BEFORE_ABOUT_TO_SPAWN_SOUND: i64 = 36;
/// Level event 3021: the item spawned (`TRIAL_SPAWNER_DETECT_PLAYER`-style event).
pub const EVENT_SPAWNED: i32 = 3021;

/// The entity's record (`OminousItemSpawner`'s fields).
#[derive(Debug, Clone, PartialEq)]
pub struct OminousItemSpawner {
    /// `item` (`DATA_ITEM`): the stack to spawn, empty after it spawned.
    pub item: ItemStack,
    /// `spawnItemAfterTicks`: when the item spawns, from the entity's age.
    pub spawn_item_after_ticks: i64,
}

impl Default for OminousItemSpawner {
    fn default() -> Self {
        Self {
            item: ItemStack::EMPTY,
            spawn_item_after_ticks: 0,
        }
    }
}

impl OminousItemSpawner {
    /// `readAdditionalSaveData`.
    pub fn load(stored: &Compound) -> Self {
        Self {
            item: stored
                .compound("item")
                .and_then(|nbt| ItemStack::from_nbt(nbt).ok())
                .unwrap_or(ItemStack::EMPTY),
            spawn_item_after_ticks: stored
                .get("spawn_item_after_ticks")
                .and_then(plank_nbt::Tag::to_long)
                .unwrap_or(0),
        }
    }

    /// `addAdditionalSaveData`.
    pub fn save(&self, out: &mut Compound) {
        if !self.item.is_empty()
            && let Ok(nbt) = self.item.to_nbt()
        {
            out.insert("item", nbt);
        }
        out.insert("spawn_item_after_ticks", self.spawn_item_after_ticks);
    }
}

/// `OminousItemSpawner.create`: a new entity holding `item`, its delay drawn from the level
/// random (60 to 120 inclusive). Added as a fresh entity; returns its id.
pub fn spawn(world: &mut dyn BlockWorld, pos: Vec3, item: ItemStack) -> Option<i32> {
    let type_id = types::type_id("minecraft:ominous_item_spawner")?;
    let info = types::info(type_id)?;
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = crate::util::uuid::insecure_uuid(&mut context.entity_random);
    let delay = i64::from(
        context
            .random
            .next_int_bounded(SPAWN_ITEM_DELAY_MAX - SPAWN_ITEM_DELAY_MIN + 1)
            + SPAWN_ITEM_DELAY_MIN,
    );
    let mut base = EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
    let spawner = OminousItemSpawner {
        item,
        spawn_item_after_ticks: delay,
    };
    set_item(&mut base, &spawner.item);
    Some(super::add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::OminousItemSpawner(spawner),
        },
    ))
}

/// The synched `DATA_ITEM` value of `stack`.
fn set_item(base: &mut EntityBase, stack: &ItemStack) {
    let Some(index) = super::data::index(base.type_id, "DATA_ITEM") else {
        return;
    };
    if stack.is_empty() {
        base.data.reset(index);
        return;
    }
    let Ok(encoded) = plank_items::wire::encode_optional_stack(stack) else {
        return;
    };
    base.data
        .set(index, super::data::DataValue::Encoded(encoded));
}

/// Decodes stored ominous item spawners (the common keys, then the entity's own).
pub fn decode(stored: &Compound, type_id: i32) -> Option<Box<Entity>> {
    let mut base: EntityBase = super::nbt::decode_common(stored, type_id, KEYS)?;
    let spawner = OminousItemSpawner::load(stored);
    set_item(&mut base, &spawner.item);
    Some(Box::new(Entity {
        base,
        kind: EntityKind::OminousItemSpawner(spawner),
    }))
}

/// The entity's tick (see the module documentation).
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get(id) else {
        return;
    };
    let EntityKind::OminousItemSpawner(spawner) = &entity.kind else {
        return;
    };
    let pos = entity.base.block_pos();
    let after = spawner.spawn_item_after_ticks;
    let age = i64::from(entity.base.tick_count);
    if age == after - TICKS_BEFORE_ABOUT_TO_SPAWN_SOUND {
        crate::redstone::interact::play_sound(
            world,
            pos,
            "minecraft:block.trial_spawner.about_to_spawn_item",
            crate::world::events::SoundSource::Neutral,
            1.0,
            1.0,
            None,
        );
    }
    if age < after {
        return;
    }
    // `spawnItem` does nothing for an empty item; the entity is killed either way.
    spawn_item(world, id);
    super::static_entity::kill_entity(world, id, None);
}

/// `OminousItemSpawner.spawnItem`: the held item as a projectile shot down or as an item
/// entity, then the level event and game event, and the item cleared.
fn spawn_item(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get(id) else {
        return;
    };
    let EntityKind::OminousItemSpawner(spawner) = &entity.kind else {
        return;
    };
    let item = spawner.item.clone();
    if item.is_empty() {
        return;
    }
    let pos = entity.base.pos;
    let block = entity.base.block_pos();
    let uuid = entity.base.uuid;
    let spawned = if dispense_projectile::config(&item).is_some() {
        dispense_projectile::shoot_ominous(world, pos, &item, uuid).map(EntityRef::Stored)
    } else {
        item::spawn(
            world,
            item.clone(),
            &SpawnSpec {
                pos: [pos.x, pos.y, pos.z],
                motion: [f64::NAN; 3],
                pickup_delay: item::DEFAULT_PICKUP_DELAY,
                thrower: None,
            },
        )
        .map(EntityRef::Stored)
    };
    let Some(spawned) = spawned else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(EntityEvent::LevelEvent {
            event: EVENT_SPAWNED,
            pos: block,
            data: 1,
        });
    world.post_game_event(
        crate::world::game_event::GameEvent::ENTITY_PLACE,
        pos,
        &crate::world::game_event::GameEventContext::of(spawned),
    );
    if let Some(EntityKind::OminousItemSpawner(spawner)) =
        world.context().entities.get_mut(id).map(|e| &mut e.kind)
    {
        spawner.item = ItemStack::EMPTY;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        set_item(&mut entity.base, &ItemStack::EMPTY);
    }
}

/// The item component accessor (kept for the entity's save and tests).
pub fn item_of(entity: &Entity) -> Option<&ItemStack> {
    match &entity.kind {
        EntityKind::OminousItemSpawner(spawner) => Some(&spawner.item),
        _ => None,
    }
}
