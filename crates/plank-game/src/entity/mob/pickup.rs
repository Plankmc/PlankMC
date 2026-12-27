//! Mob item pickup (M11a design §5 ZS, M2.3): `Mob.aiStep`'s looting part, `pickUpItem` and
//! `equipItemIfPossible`, with Paper's `entity.pickup_item` and `entity.drop_item` hooks.
//!
//! **The scan** ([`tick`]): a mob that can pick up loot, alive, with `mob_griefing` on, looks at
//! the items in its box inflated by (1, 0, 1), in query order: alive, not empty, without a
//! pickup delay, and wanted (zombies refuse glow ink sacs, skeletons spears).
//!
//! **The equip** ([`equip_item_if_possible`]): the slot is the item's `equippable` slot (when
//! the mob may wear it there), else the main hand. A worn slot is replaced by better armour
//! (armour, then toughness), the main hand by a better weapon (a skeleton prefers
//! `#skeleton_preferred_weapons`, then attack damage); ties go to more enchantments, then less
//! damage, then a custom name. Armour that cannot replace falls back to an empty main hand.
//! Paper asks `entity.pickup_item` when vanilla accepts (a cancel keeps the item on the
//! ground; forcing a refused pickup is a known gap). The old item drops when
//! `max(E.nextFloat() − 0.1, 0)` is below its drop chance (a new item at the mob, its draws from
//! `E`, through `entity.drop_item`); the new one (armour one item, hands the whole stack) is
//! equipped with a guaranteed drop and the mob becomes persistent. Equipping plays the item's
//! equip sound (a seeded sound: one `E.nextLong()`) unless the mob is silent or the stack is
//! the same, and runs the species' `onEquipItem` (the skeleton's weapon goal). The item sends
//! the take animation, shrinks, and is discarded when empty.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemStack};
use plank_types::Vec3;

use super::MobCtx;
use crate::entity::events::EntityEvent;
use crate::entity::index::IndexEntry;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::hooks::{Decision, EntityDropItem, EntityPickupItem, ItemRef, Observed};
use crate::menu::slot::equippable;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::game_event::post_equip_event;

/// The armour slots (`EquipmentSlot.Type.HUMANOID_ARMOR`).
const fn is_armor(slot: EquipmentSlot) -> bool {
    matches!(
        slot,
        EquipmentSlot::Feet | EquipmentSlot::Legs | EquipmentSlot::Chest | EquipmentSlot::Head
    )
}

/// `EquipmentSlot.limit`: one item for the armour, body and saddle slots, five in the off
/// hand, the whole stack in the main hand.
fn limit(slot: EquipmentSlot, stack: &mut ItemStack) -> ItemStack {
    let count = match slot {
        EquipmentSlot::Mainhand => return std::mem::replace(stack, ItemStack::EMPTY),
        EquipmentSlot::Offhand => 5,
        _ => 1,
    };
    stack.split(count)
}

/// Whether `stack` is in item tag `tag`.
fn item_tagged(stack: &ItemStack, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:item", tag)
        .is_some_and(|t| t.contains(u32::from(stack.item().raw())))
}

/// `wantsToPickUp` (and `canHoldItem`) of a mob of type `type_id`.
fn wants_to_pick_up(type_id: i32, stack: &ItemStack) -> bool {
    match crate::entity::types::type_name(type_id) {
        Some(
            "minecraft:zombie"
            | "minecraft:husk"
            | "minecraft:zombie_villager"
            | "minecraft:frostbite",
        ) => stack.item().name() != "minecraft:glow_ink_sac",
        // ZF: the drowned refuses spears too; the zombified piglin takes what it can hold.
        Some("minecraft:drowned") => {
            stack.item().name() != "minecraft:glow_ink_sac"
                && !item_tagged(stack, "minecraft:spears")
        }
        // `AbstractSkeleton.wantsToPickUp`.
        Some(
            "minecraft:skeleton"
            | "minecraft:stray"
            | "minecraft:bogged"
            | "minecraft:parched"
            | "minecraft:wither_skeleton",
        ) => !item_tagged(stack, "minecraft:spears"),
        // M11c1 PG: the brute takes golden axes only (the piglin asks its brain, see
        // `tick_with`).
        Some("minecraft:piglin_brute") => stack.item().name() == "minecraft:golden_axe",
        // CU: `canHoldItem`, for an adult sulfur cube without a body item (the caller checks
        // the rest).
        Some("minecraft:sulfur_cube") => item_tagged(stack, "minecraft:sulfur_cube_swallowable"),
        _ => true,
    }
}

/// The pickup part of `Mob.aiStep` for the mob in `cx` (see the module documentation).
pub fn tick(cx: &mut MobCtx<'_>) {
    tick_with(cx, None);
}

/// [`tick`] with the mob's detached AI (M11c1 PG: a piglin's `wantsToPickUp` and
/// `pickUpItem` read and write its brain, and stop its navigation).
pub fn tick_with(cx: &mut MobCtx<'_>, mut ai: Option<&mut crate::entity::ai::MobAi>) {
    let Some(entity) = cx.entity() else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    // CU: a sulfur cube's `canPickUpLoot` is "no body item", whatever the flag.
    let can_pick_up = match &mob.species {
        super::species::Species::SulfurCube(data) => !data.has_body,
        // M11d AL: `Allay.canPickUpLoot` is dynamic: no pickup cooldown and a held item.
        super::species::Species::Allay(_) => {
            let on_cooldown = ai
                .as_deref()
                .and_then(|ai| ai.brain.as_deref())
                .is_some_and(|brain| {
                    brain
                        .memories
                        .has(crate::entity::ai::brain::memory::MemoryId::ItemPickupCooldownTicks)
                });
            super::kinds::allay::can_pick_up_loot(cx, on_cooldown)
        }
        _ => mob.mob.can_pick_up_loot,
    };
    if !can_pick_up || !cx.is_alive() || mob.living.dead || !cx.rules().mob_griefing {
        return;
    }
    let type_id = entity.base.type_id;
    let piglin = matches!(mob.species, super::species::Species::Piglin(_));
    let mut aabb = entity.base.bounding_box();
    aabb[0] -= 1.0;
    aabb[2] -= 1.0;
    aabb[3] += 1.0;
    aabb[5] += 1.0;
    let entities = &cx.world.context_ref().entities;
    let candidates: Vec<i32> = entities
        .query(&aabb, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            IndexEntry::Entity(id) => Some(id),
            IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            matches!(
                entities.get(*id).map(|e| &e.kind),
                Some(EntityKind::Item(_))
            )
        })
        .collect();
    for id in candidates {
        let ready = match cx.world.context_ref().entities.get(id) {
            Some(entity) => match &entity.kind {
                EntityKind::Item(item) => {
                    entity.base.is_alive()
                        && !item.stack().is_empty()
                        && item.pickup_delay == 0
                        && if piglin {
                            ai.as_deref()
                                .and_then(|ai| ai.brain.as_deref())
                                .is_some_and(|brain| {
                                    super::kinds::piglin::wants_to_pick_up(
                                        cx,
                                        &brain.memories,
                                        item.stack(),
                                    )
                                })
                        } else if matches!(cx.mob().species, super::species::Species::Fox(_)) {
                            // FO: `Fox.canHoldItem`.
                            super::kinds::fox::can_hold_item(cx, item.stack())
                        } else if matches!(cx.mob().species, super::species::Species::Allay(_)) {
                            // M11d AL: the held item, `mob_griefing` and the inventory room.
                            super::kinds::allay::wants_to_pick_up(cx, item.stack())
                        } else if matches!(cx.mob().species, super::species::Species::Panda(_)) {
                            // PN: `Panda.canPickUpAndEat`, an empty main hand and ground
                            // food.
                            super::kinds::panda::can_pick_up_and_eat_item(cx, item.stack())
                        } else {
                            wants_to_pick_up(type_id, item.stack())
                        }
                }
                _ => false,
            },
            None => false,
        };
        if ready && piglin {
            super::kinds::piglin::pick_up_item(cx, ai.as_deref_mut(), id);
        } else if ready && matches!(cx.mob().species, super::species::Species::Allay(_)) {
            // M11d AL: the item goes into the allay's inventory, not a slot.
            super::kinds::allay::pick_up_item(cx, id);
        } else if ready {
            pick_up_item(cx, id);
        }
        if !cx.is_alive() {
            return;
        }
    }
}

/// `pickUpItem(item)`: equips what it can, then the take animation, the shrink and the
/// discard of an emptied item.
pub(crate) fn pick_up_item(cx: &mut MobCtx<'_>, item_entity: i32) {
    // M11e BF: a villager stores picked items in its inventory (`Villager.pickUpItem`).
    if matches!(cx.mob().species, super::species::Species::Villager(_)) {
        crate::entity::ai::brain::behaviors::villager_farm::pick_up_item(cx, item_entity);
        return;
    }
    let Some(stack) = item_stack(cx, item_entity) else {
        return;
    };
    // FO: `Fox.pickUpItem` splits the stack itself and discards the item entity.
    if matches!(cx.mob().species, super::species::Species::Fox(_)) {
        super::kinds::fox::pick_up_item(cx, item_entity, &stack);
        return;
    }
    // CU: `SulfurCube.pickUpItem` swallows one item instead of equipping.
    if matches!(cx.mob().species, super::species::Species::SulfurCube(_)) {
        if super::kinds::sulfur_cube::pick_up_item(cx, item_entity, &stack) {
            finish_take(cx, item_entity, &stack, 1);
        }
        return;
    }
    // PN: `Panda.pickUpItem` takes the whole stack to its main hand with a guaranteed drop.
    if matches!(cx.mob().species, super::species::Species::Panda(_)) {
        if super::kinds::panda::pick_up_item(cx, &stack) {
            let count = stack.count();
            finish_take(cx, item_entity, &stack, count);
        }
        return;
    }
    // `Raider.pickUpItem`: the wave without a leader gets one.
    if crate::entity::ai::goal::raider::take_leader_banner(cx, item_entity, &stack) {
        return;
    }
    // M11c1 IP: without a raid a pillager only picks up banners (`Pillager.pickUpItem`).
    if matches!(cx.mob().species, super::species::Species::Pillager(_))
        && !super::kinds::pillager::picks_up(&stack)
    {
        return;
    }
    let taken = equip(cx, Some(item_entity), stack.clone());
    if taken.is_empty() {
        return;
    }
    finish_take(cx, item_entity, &stack, taken.count());
}

/// `take(item, amount)`: the take animation, the pickup observation, the shrink and the
/// discard of an emptied item.
pub(crate) fn finish_take(cx: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack, count: i32) {
    announce_take(cx, item_entity, stack, count);
    thrown_item_picked_up(cx, item_entity, stack);
    let emptied = match cx
        .world
        .context()
        .entities
        .get_mut(item_entity)
        .map(|e| &mut e.kind)
    {
        Some(EntityKind::Item(item)) => {
            item.stack_mut().shrink(count);
            item.stack().is_empty()
        }
        _ => false,
    };
    if emptied {
        remove_entity(cx.world, item_entity, RemovalReason::Discarded);
    }
}

/// The take animation of `amount` items and the observation of `stack`, the item entity's
/// stack before the pickup.
pub(crate) fn announce_take(cx: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack, amount: i32) {
    let collector = cx.id;
    cx.world
        .context()
        .events
        .entities
        .push(EntityEvent::TakeItem {
            item: item_entity,
            collector,
            amount,
        });
    cx.world
        .context()
        .observe(|| Observed::ItemPickedUpByEntity {
            entity: collector,
            item_entity,
            item: ItemRef::of(stack),
        });
}

/// `LivingEntity.onItemPickup`: a player-thrown item taken by a mob fires the thrown-item
/// trigger for the thrower, with this mob as the entity and `stack` as the item's stack at
/// that moment.
pub(crate) fn thrown_item_picked_up(cx: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack) {
    let thrower = cx
        .world
        .context_ref()
        .entities
        .get(item_entity)
        .and_then(|entity| match &entity.kind {
            EntityKind::Item(item) => item.thrower,
            _ => None,
        });
    if let Some(thrower_uuid) = thrower
        && let Some(player_facts) = cx
            .world
            .players()
            .iter()
            .find(|facts| facts.uuid == thrower_uuid)
    {
        let player = player_facts.entity_id;
        let entity = super::tame::fact_of_cx(cx);
        cx.world.context().award.trigger_facts(
            player,
            crate::award::trigger::THROWN_ITEM_PICKED_UP_BY_ENTITY,
            crate::award::TriggerFacts {
                item: Some(stack.clone()),
                entity: Some(entity),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
}

/// The stack of the item entity `id`.
fn item_stack(cx: &MobCtx<'_>, id: i32) -> Option<ItemStack> {
    match &cx.world.context_ref().entities.get(id)?.kind {
        EntityKind::Item(item) => Some(item.stack().clone()),
        _ => None,
    }
}

/// `equipItemIfPossible` of the item entity `item_entity`: whether the mob took it.
pub fn equip_item_if_possible(cx: &mut MobCtx<'_>, item_entity: i32) -> bool {
    item_stack(cx, item_entity).is_some_and(|stack| !equip(cx, Some(item_entity), stack).is_empty())
}

/// `getEquipmentSlotForItem`: the `equippable` slot when the mob may use it, else the main
/// hand (every slot is usable by the reference mobs).
fn slot_for(stack: &ItemStack) -> EquipmentSlot {
    equippable(stack).map_or(EquipmentSlot::Mainhand, |e| e.slot)
}

/// `isEquippableInSlot` for a mob of type `type_id`.
fn equippable_in(type_id: i32, stack: &ItemStack, slot: EquipmentSlot) -> bool {
    match equippable(stack) {
        None => slot == EquipmentSlot::Mainhand,
        Some(equippable) => {
            equippable.slot == slot
                && equippable.allowed_entities.as_ref().is_none_or(|set| {
                    u32::try_from(type_id).is_ok_and(|id| match set {
                        plank_items::registry::HolderSet::Direct(_) => set.contains_direct(id),
                        plank_items::registry::HolderSet::Tag(tag) => {
                            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                                .is_some_and(|t| t.contains(id))
                        }
                    })
                })
        }
    }
}

/// `getApproximateAttributeWith(stack, attribute, slot)`: the mob's base value through the
/// stack's `attribute_modifiers` for `slot` (`ItemAttributeModifiers.compute`).
fn approximate(cx: &MobCtx<'_>, stack: &ItemStack, attribute: &str, slot: EquipmentSlot) -> f64 {
    let attributes = &cx.mob().living.attributes;
    let base = if attributes.has_attribute(attribute) {
        attributes.base(attribute)
    } else {
        0.0
    };
    let mut value = base;
    if let Some(plank_items::ComponentValue::AttributeModifiers(entries)) =
        stack.get(ComponentType::ATTRIBUTE_MODIFIERS)
    {
        use plank_items::components::attribute::AttributeOperation as Op;
        for entry in entries.iter() {
            if entry.attribute.name() != attribute
                || !crate::attribute::equipment::slot_group_matches(entry.slot, slot)
            {
                continue;
            }
            value += match entry.operation {
                Op::AddValue => entry.amount,
                Op::AddMultipliedBase => entry.amount * base,
                Op::AddMultipliedTotal => entry.amount * value,
            };
        }
    }
    value
}

/// `canReplaceCurrentItem(stack)` (M11c1 PG, the piglin's): against the item in the stack's
/// slot.
pub(crate) fn can_replace_current_item(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    let slot = slot_for(stack);
    let current = cx.mob().mob.equipment.get(slot).clone();
    can_replace(cx, stack, &current, slot)
}

/// `canReplaceEqualItem`: more enchantments, then less damage, then a custom name.
fn replaces_equal(new: &ItemStack, current: &ItemStack) -> bool {
    let (new_count, old_count) = (
        crate::enchant::item_enchantments(new).len(),
        crate::enchant::item_enchantments(current).len(),
    );
    if new_count != old_count {
        return new_count > old_count;
    }
    if new.damage() != current.damage() {
        return new.damage() < current.damage();
    }
    new.has(ComponentType::CUSTOM_NAME) && !current.has(ComponentType::CUSTOM_NAME)
}

/// `canReplaceCurrentItem(new, current, slot)`.
#[allow(clippy::float_cmp, reason = "vanilla compares the doubles exactly")]
fn can_replace(cx: &MobCtx<'_>, new: &ItemStack, current: &ItemStack, slot: EquipmentSlot) -> bool {
    use crate::attribute::definitions::names;
    // M11c1 PG: the piglin's preferences (`Piglin.canReplaceCurrentItem`).
    if let Some(answer) = super::kinds::piglin::can_replace(cx, new, current) {
        return answer;
    }
    if current.is_empty() {
        return true;
    }
    // ZF: a drowned keeps its nautilus shell.
    let type_name = crate::entity::types::type_name(cx.type_id());
    if type_name == Some("minecraft:drowned") && current.item().name() == "minecraft:nautilus_shell"
    {
        return false;
    }
    if is_armor(slot) {
        if crate::enchant::prevents_armor_change(current) {
            return false;
        }
        let (new_armor, old_armor) = (
            approximate(cx, new, names::ARMOR, slot),
            approximate(cx, current, names::ARMOR, slot),
        );
        if new_armor != old_armor {
            return new_armor > old_armor;
        }
        let (new_tough, old_tough) = (
            approximate(cx, new, names::ARMOR_TOUGHNESS, slot),
            approximate(cx, current, names::ARMOR_TOUGHNESS, slot),
        );
        if new_tough != old_tough {
            return new_tough > old_tough;
        }
        return replaces_equal(new, current);
    }
    if slot != EquipmentSlot::Mainhand {
        return false;
    }
    let preferred = match type_name {
        Some("minecraft:skeleton") => Some("minecraft:skeleton_preferred_weapons"),
        Some("minecraft:drowned") => Some("minecraft:drowned_preferred_weapons"),
        Some("minecraft:frostbite") => Some("minecraft:frostbite_preferred_weapons"),
        Some("minecraft:pillager") => Some("minecraft:pillager_preferred_weapons"),
        _ => None,
    };
    if let Some(tag) = preferred {
        match (item_tagged(current, tag), item_tagged(new, tag)) {
            (true, false) => return false,
            (false, true) => return true,
            _ => {}
        }
    }
    let (new_damage, old_damage) = (
        approximate(cx, new, names::ATTACK_DAMAGE, slot),
        approximate(cx, current, names::ATTACK_DAMAGE, slot),
    );
    if new_damage != old_damage {
        return new_damage > old_damage;
    }
    replaces_equal(new, current)
}

/// `equipItemIfPossible(level, stack)` without an item entity (M11c1 PG: the piglin's own
/// equips): no pickup hook. What was equipped, empty when nothing was.
pub(crate) fn equip_stack(cx: &mut MobCtx<'_>, stack: ItemStack) -> ItemStack {
    equip(cx, None, stack)
}

/// `equipItemIfPossible(stack, item)` (see the module documentation): what was equipped,
/// empty when nothing was. Without an item entity Paper asks no hook.
/// The slot `stack` can take and the item it would displace: the item's own slot when the
/// mob may wear it there and the wearer may swap, with armour that cannot replace the worn
/// piece falling back to an empty main hand. `None` when no swap is allowed.
fn slot_this_can_take(cx: &MobCtx<'_>, stack: &ItemStack) -> Option<(EquipmentSlot, ItemStack)> {
    let kind = cx.type_id();
    let mut wear_slot = slot_for(stack);
    if !equippable_in(kind, stack, wear_slot) {
        return None;
    }
    let mut displaced = cx.mob().mob.equipment.get(wear_slot).clone();
    let mut may_swap = can_replace(cx, stack, &displaced, wear_slot);
    if is_armor(wear_slot) && !may_swap {
        wear_slot = EquipmentSlot::Mainhand;
        displaced = cx.mob().mob.equipment.get(wear_slot).clone();
        may_swap = displaced.is_empty();
    }
    may_swap.then_some((wear_slot, displaced))
}

/// Whether the pickup hook refuses `stack` from `item_entity`, `remaining` of it staying on
/// the ground: no item entity asks nothing.
pub(crate) fn pickup_refused_by_hook(
    cx: &MobCtx<'_>,
    item_entity: Option<i32>,
    stack: &ItemStack,
    remaining: i32,
) -> bool {
    let Some(item_entity) = item_entity else {
        return false;
    };
    let event = EntityPickupItem {
        entity: cx.id,
        item_entity,
        item: ItemRef::of(stack),
        remaining,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    matches!(
        hooks.ask(|hooks| hooks.entity_pickup_item(scope, &event)),
        Decision::Cancel
    )
}

fn equip(cx: &mut MobCtx<'_>, item_entity: Option<i32>, mut stack: ItemStack) -> ItemStack {
    let Some((wear_slot, displaced)) = slot_this_can_take(cx, &stack) else {
        return ItemStack::EMPTY;
    };
    if pickup_refused_by_hook(cx, item_entity, &stack, 0) {
        return ItemStack::EMPTY;
    }
    // The roll is drawn only for a displaced item, and before it drops.
    let displaced_chance = cx.mob().mob.drop_chances.get(wear_slot);
    if !displaced.is_empty() && (cx.e().next_float() - 0.1).max(0.0) < displaced_chance {
        drop_at_mob(cx, displaced.clone());
    }
    let worn = limit(wear_slot, &mut stack);
    set_item_slot(cx, wear_slot, &displaced, worn.clone());
    let mob = cx.mob_mut();
    mob.mob.drop_chances.set(wear_slot, 2.0);
    mob.mob.persistence_required = true;
    worn
}

/// `setItemSlot(slot, stack)` with the whole of `onEquipItem`: the slot, the equip sound, the
/// equip game event and the species' part.
pub(crate) fn set_item_slot(
    cx: &mut MobCtx<'_>,
    slot: EquipmentSlot,
    old: &ItemStack,
    stack: ItemStack,
) {
    let sound = (!old.is_same_item_same_components(&stack))
        .then(|| equippable(&stack).filter(|e| e.slot == slot).cloned())
        .flatten();
    let equipped = stack.clone();
    cx.mob_mut().mob.equipment.set(slot, stack);
    if let Some(equippable) = sound
        && !cx.base().silent
        && let Some(holder) = equippable.equip_sound.as_ref()
    {
        let _seed = cx.e().next_long();
        if let Some(id) = sound_id(holder) {
            cx.sound(id, 1.0, 1.0);
        }
    }
    post_equip_event(
        &mut *cx.world,
        EntityRef::Stored(cx.id),
        slot,
        old,
        &equipped,
    );
    super::kinds::on_equip(None, cx, slot);
}

/// Announces what a mount screen did to the saddle or armour slot of the mob `id`, after the
/// slot was written. An item put in runs `onEquipItem` twice (`ArmorSlot.setByPlayer`, then
/// the mount's `setItemSlot`): the equip sound with its draw, and `equip`, each time. One
/// taken out posts `unequip` `removals` times.
pub fn announce_screen_change(
    world: &mut dyn BlockWorld,
    id: i32,
    slot: EquipmentSlot,
    old: &ItemStack,
    new: &ItemStack,
    removals: u8,
) {
    let wearer = EntityRef::Stored(id);
    if new.is_empty() {
        for _ in 0..removals {
            post_equip_event(world, wearer, slot, old, new);
        }
        return;
    }
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    for _ in 0..2 {
        screen_equip_sound(&mut cx, slot, new);
        post_equip_event(&mut *cx.world, wearer, slot, old, new);
    }
}

/// `onEquipItem`'s sound for a mount screen's slot: the species' saddle sound, or the item's
/// own for armour.
fn screen_equip_sound(cx: &mut MobCtx<'_>, slot: EquipmentSlot, stack: &ItemStack) {
    use super::species::Species;

    let Some(equippable) = equippable(stack).filter(|e| e.slot == slot) else {
        return;
    };
    if cx.base().silent {
        return;
    }
    let _seed = cx.e().next_long();
    let sound = if slot == EquipmentSlot::Saddle {
        let name = match cx.mob().species {
            Species::Camel(_)
            | Species::CamelHusk(_)
            | Species::Nautilus(_)
            | Species::ZombieNautilus(_) => super::saddle::saddle_sound(cx.mob()),
            // The horses, the only other mounts with a screen and a saddle.
            _ => "minecraft:entity.horse.saddle",
        };
        super::sounds::sound_id(name)
    } else {
        equippable.equip_sound.as_ref().and_then(sound_id)
    };
    if let Some(sound) = sound {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// `setItemSlot(slot, stack)` without the equip sound, which stays with the caller: the slot
/// changes and the equip game event follows. Returns the stack that left the slot.
pub(crate) fn replace_item_slot(
    cx: &mut MobCtx<'_>,
    slot: EquipmentSlot,
    stack: ItemStack,
) -> ItemStack {
    let held = cx.mob().mob.equipment.get(slot);
    // The same item with the same components tells nothing.
    if held.is_same_item_same_components(&stack) {
        return cx.mob_mut().mob.equipment.set(slot, stack);
    }
    let old = cx.mob_mut().mob.equipment.set(slot, stack.clone());
    post_equip_event(&mut *cx.world, EntityRef::Stored(cx.id), slot, &old, &stack);
    old
}

/// The `minecraft:sound_event` id of a sound holder.
fn sound_id(holder: &plank_items::components::records::SoundHolder) -> Option<u32> {
    match holder {
        plank_items::registry::Holder::Reference(sound) => Some(sound.id()),
        plank_items::registry::Holder::Direct(direct) => {
            crate::interaction::consume::named_sound(&direct.sound_id.to_string())
        }
    }
}

/// `spawnAtLocation(stack)` outside a death: a new item at the mob (its id, then its UUID, yaw
/// and motion from `E`) with the default pickup delay, through Paper's `entity.drop_item`
/// hook (a cancel adds nothing; the draws stay made).
pub(crate) fn drop_at_mob(cx: &mut MobCtx<'_>, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let pos: Vec3 = cx.base().pos;
    let context = cx.world.context();
    let id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = item::default_motion(random);
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    let me = cx.id;
    let event = EntityDropItem {
        entity: me,
        item_entity: id,
        item: ItemRef::of(&stack),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_drop_item(scope, &event)),
        Decision::Cancel
    ) {
        return;
    }
    let item = ItemRef::of(&stack);
    let added =
        crate::entity::add_fresh_entity(cx.world, item::new_entity(id, uuid, stack, &spec, yaw));
    cx.world
        .context()
        .observe(|| Observed::ItemDroppedByEntity {
            entity: me,
            item_entity: added,
            item,
        });
}

#[cfg(test)]
mod tests;
