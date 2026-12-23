//! Generic equipment shearing: shears on a mob take a shearable worn item off.
//!
//! The official path sits in the entity interaction, before the mob's own interaction: the
//! held item is shears, the mob can be sheared (`canShearEquipment`), the player is not
//! sneaking (the secondary use is inactive), and the first worn stack (in equipment-slot
//! declaration order) whose equippable component allows shearing comes off. Taking it off
//! drops it at the average passenger attachment, posts the `SHEAR` game event, fires the
//! `player_sheared_equipment` trigger and plays the equippable's shearing sound; the shears'
//! durability is the caller's (`hurtAndBreak(1)`).
//!
//! Who can be sheared: a wolf only by its owner, a villager never (26.3: Paper's rule; 26.4:
//! the abstract villager's, which also covers the wandering trader), every other mob unless
//! it already carries a passenger. In 26.4 the equippable's slot must also match the slot the
//! stack sits in, its shearing sound is optional, and the trigger fires only when the drop
//! actually spawned; in 26.3 the slot need not match, the sound is always present, and the
//! trigger fires whether the drop spawned or not. A stack carrying `prevent_armor_change`
//! (the curse of binding) is skipped unless the player is creative.
//!
//! [`interact`] runs at the head of the mob interaction dispatch
//! ([`super::kinds::interact`]), ahead of every kind's own branches — mounting a saddled pig
//! or a harnessed happy ghast included — exactly as the official entity interaction does.

use plank_items::components::equippable::{EquipmentSlot, Equippable};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{GameMode, Vec3};

use super::species::Species;
use super::steer;
use super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::interaction::place_context::Hand;
use crate::world::game_event::{GameEvent, GameEventContext};

/// Whether the mob's species refuses shearing outright: a wolf (its owner rule is the
/// player's, checked in [`can_shear_equipment`]), a villager in both versions (Paper's rule
/// in 26.3, the abstract villager's in 26.4), and a wandering trader in 26.4 only (the
/// abstract villager covers it there; Paper's 26.3 rule names only the villager). Both are
/// measured: the Paper 26.3 server shears the trader, the Paper 26.4 server does not
/// (`differential_paper_gates`).
fn refused(mob: &Mob) -> bool {
    match mob.species {
        Species::Wolf(_) | Species::Villager(_) => true,
        Species::WanderingTrader(_) => {
            plank_data::game_data::current() == plank_data::GameVersion::V26_4
        }
        _ => false,
    }
}

/// Whether the player `player` may shear equipment off the mob in `cx`
/// (`canShearEquipment`, without the entity interaction's own shears and sneaking checks):
/// the species refusals of [`refused`], a wolf only by its owner, and every other mob unless
/// it already is a vehicle (carries a passenger).
pub fn can_shear_equipment(cx: &MobCtx<'_>, player: i32) -> bool {
    if let Species::Wolf(wolf) = &cx.mob().species {
        return wolf.tame.is_owned_by_entity(cx, EntityRef::Player(player));
    }
    !refused(cx.mob()) && cx.base().passenger_ids.is_empty()
}

/// The equippable component of `stack` in `slot` when a shear attempt considers it: it
/// allows shearing, and in 26.4 its slot matches the slot the stack sits in.
fn shearable(
    stack: &ItemStack,
    slot: EquipmentSlot,
    version: plank_data::GameVersion,
) -> Option<std::sync::Arc<Equippable>> {
    let ComponentValue::Equippable(equippable) = stack.get(ComponentType::EQUIPPABLE)? else {
        return None;
    };
    if !equippable.can_be_sheared {
        return None;
    }
    if version == plank_data::GameVersion::V26_4 && equippable.slot != slot {
        return None;
    }
    Some(equippable.clone())
}

/// The first slot of `mob` (in declaration order) whose stack a shear attempt by a
/// `creative`-ness-matching player would take: an equippable component that allows
/// shearing, in 26.4 in its own slot, skipping a `prevent_armor_change` stack unless
/// the player is creative. The permission and passenger rules are the attempt's, not
/// this read's; the application snapshots this slot before an interaction and reads
/// the outcome (the shears' one damage, `Mob.shearItem`) off it.
pub fn first_shearable_slot(mob: &Mob, creative: bool) -> Option<EquipmentSlot> {
    let version = plank_data::game_data::current();
    EquipmentSlot::ALL.iter().copied().find(|slot| {
        let stack = mob.mob.equipment.get(*slot);
        shearable(stack, *slot, version).is_some()
            && (creative || !crate::enchant::prevents_armor_change(stack))
    })
}

/// The entity interaction's equipment-shearing branch for the mob in `cx`: whether it took a
/// worn item off. The shears' own durability is the caller's.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> bool {
    if steer::held_item(cx.world.as_dyn(), player, hand).name() != "minecraft:shears" {
        return false;
    }
    let (sneaking, creative) = steer::player_facts(cx.world.as_dyn(), player)
        .map_or((false, false), |facts| {
            (facts.sneaking, facts.game_mode == GameMode::Creative)
        });
    if sneaking || !can_shear_equipment(cx, player) {
        return false;
    }
    let version = plank_data::game_data::current();
    for slot in EquipmentSlot::ALL.iter().copied() {
        let stack = cx.mob().mob.equipment.get(slot).clone();
        let Some(equippable) = shearable(&stack, slot, version) else {
            continue;
        };
        if crate::enchant::prevents_armor_change(&stack) && !creative {
            continue;
        }
        cx.wear_held(1);
        shear_item(cx, player, slot, &stack, &equippable);
        return true;
    }
    false
}

/// Taking `stack` out of `slot`: the slot empties (`unequip`), the `shear` game event posts, the stack
/// drops at the passenger-attachment average, the trigger fires (in 26.4 only when the drop
/// spawned), and the equippable's shearing sound plays at the mob.
fn shear_item(
    cx: &mut MobCtx<'_>,
    player: i32,
    slot: EquipmentSlot,
    stack: &ItemStack,
    equippable: &Equippable,
) {
    super::pickup::replace_item_slot(cx, slot, ItemStack::EMPTY);
    let pos = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::SHEAR,
        pos,
        &GameEventContext::of(EntityRef::Player(player)),
    );
    let offset = passenger_offset(cx);
    let spawned = super::kinds::sheep::spawn_with_offset_vec(cx, stack.clone(), offset);
    let fires =
        plank_data::game_data::current() != plank_data::GameVersion::V26_4 || spawned.is_some();
    if fires {
        let fact = super::tame::fact_of_cx(cx);
        cx.world.context().award.trigger_facts(
            player,
            crate::award::trigger::PLAYER_SHEARED_EQUIPMENT,
            crate::award::TriggerFacts {
                item: Some(stack.clone()),
                entity: Some(fact),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
    play_shearing_sound(cx, equippable);
}

/// The average PASSENGER attachment point of the mob in `cx` (unrotated), the drop offset:
/// the type's table average scaled by its `getScale`, or the top of its (already scaled)
/// box for a type without an entry.
fn passenger_offset(cx: &MobCtx<'_>) -> Vec3 {
    let name = crate::entity::types::type_name(cx.type_id()).unwrap_or_default();
    let height = f64::from(cx.base().height);
    let scale = f64::from(super::scale_of(cx.mob()));
    crate::entity::attachments::passenger_average(name, height, cx.mob().is_baby(), scale)
}

/// The equippable's shearing sound at the mob (`playSound` at 1.0/1.0: a silent mob plays
/// nothing, and a 26.4 equippable may carry no sound at all).
fn play_shearing_sound(cx: &mut MobCtx<'_>, equippable: &Equippable) {
    let Some(holder) = equippable.shearing_sound.as_ref() else {
        return;
    };
    let sound = match holder {
        plank_items::registry::Holder::Reference(sound) => Some(sound.id()),
        plank_items::registry::Holder::Direct(direct) => {
            crate::interaction::consume::named_sound(&direct.sound_id.to_string())
        }
    };
    if let Some(sound) = sound {
        cx.sound(sound, 1.0, 1.0);
    }
}

#[cfg(test)]
mod tests;
