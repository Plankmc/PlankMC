//! Saddle helpers (M11d SK-R): the saddle equipment slot shared by every rideable mob.
//!
//! [`is_saddleable`] is the kind's `Saddleable.isSaddleable` (an alive adult whose kind
//! allows a saddle, the `can_use_saddle` hook), [`is_saddled`] reads the saddle slot and
//! [`equip_saddle`] writes it with the saddle sound. The saddle item use, the dispenser row,
//! the drop on death and the horse screen are the riding packages' work.

use plank_items::ItemId;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use super::kinds;
use super::sounds::sound_id;
use super::{Mob, MobCtx};
use crate::interaction::place_context::Hand;

/// The `minecraft:saddle` item (looked up once).
fn saddle_item() -> Option<ItemId> {
    static ID: std::sync::OnceLock<Option<ItemId>> = std::sync::OnceLock::new();
    *ID.get_or_init(|| ItemId::from_name("minecraft:saddle"))
}

/// `Saddleable.isSaddled`: the saddle equipment slot holds a saddle.
pub fn is_saddled(mob: &Mob) -> bool {
    saddle_item()
        .is_some_and(|saddle| mob.mob.equipment.get(EquipmentSlot::Saddle).item() == saddle)
}

/// `Saddleable.isSaddleable`: an alive adult whose kind allows a saddle (`can_use_saddle`).
pub fn is_saddleable(cx: &MobCtx<'_>) -> bool {
    is_saddleable_mob(cx.mob())
}

/// [`is_saddleable`] without a mob context (the dispenser row reads the record).
pub fn is_saddleable_mob(mob: &Mob) -> bool {
    !mob.is_baby() && mob.living.health > 0.0 && kinds::can_use_saddle(mob)
}

/// `Saddleable.equipSaddle`: writes a saddle into the saddle slot and plays the saddle sound.
/// Whether it equipped: only a saddleable, unsaddled mob.
pub fn equip_saddle(cx: &mut MobCtx<'_>) -> bool {
    equip_saddle_with_sound(cx, true)
}

/// [`equip_saddle`] without the equip sound: the dispenser path, where vanilla sets the slot
/// directly.
pub fn equip_saddle_silently(cx: &mut MobCtx<'_>) -> bool {
    equip_saddle_with_sound(cx, false)
}

/// The equip sound of `mob`'s saddle (`getEquipSound`): the pig's by default, the strider's,
/// the camel's and the camel husk's.
pub fn saddle_sound(mob: &Mob) -> &'static str {
    match mob.species {
        super::species::Species::Strider(_) => "minecraft:entity.strider.saddle",
        super::species::Species::Camel(_) => "minecraft:entity.camel.saddle",
        super::species::Species::CamelHusk(_) => "minecraft:entity.camel_husk.saddle",
        // M11d NT: the underwater form when it last ticked in water.
        super::species::Species::Nautilus(_) | super::species::Species::ZombieNautilus(_) => {
            if mob
                .species
                .nautilus_base()
                .is_some_and(|base| base.in_water)
            {
                "minecraft:item.nautilus_saddle_underwater_equip"
            } else {
                "minecraft:item.nautilus_saddle_equip"
            }
        }
        _ => "minecraft:entity.pig.saddle",
    }
}

fn equip_saddle_with_sound(cx: &mut MobCtx<'_>, sound: bool) -> bool {
    let Some(saddle) = saddle_item() else {
        return false;
    };
    equip_saddle_stack(cx, ItemStack::of(saddle, 1), sound)
}

fn equip_saddle_stack(cx: &mut MobCtx<'_>, saddle: ItemStack, sound: bool) -> bool {
    if is_saddled(cx.mob()) || !is_saddleable(cx) {
        return false;
    }
    super::pickup::replace_item_slot(cx, EquipmentSlot::Saddle, saddle);
    if sound && let Some(sound) = sound_id(saddle_sound(cx.mob())) {
        cx.sound(sound, 1.0, 1.0);
    }
    true
}

/// `ItemStack.interactLivingEntity`'s saddle equip: the saddle held by `player` in `hand`
/// equips into the mob's saddle slot: `split(1)` of the held stack, a guaranteed drop.
pub fn try_equip_from_use(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> bool {
    let held = cx.held_stack(player, hand);
    let saddle = crate::menu::slot::equippable(&held).is_some_and(|equippable| {
        equippable.slot == EquipmentSlot::Saddle && equippable.equip_on_interact
    });
    if !saddle
        || !cx.mob().mob.equipment.get(EquipmentSlot::Saddle).is_empty()
        || !crate::menu::slot::is_equippable_on(&held, EquipmentSlot::Saddle, cx.type_id())
    {
        return false;
    }
    if !equip_saddle_stack(cx, held.copy_with_count(1), true) {
        return false;
    }
    cx.shrink_held();
    cx.mob_mut()
        .mob
        .drop_chances
        .set(EquipmentSlot::Saddle, 2.0);
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test data")]

    use plank_types::Vec3;

    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn m11d_seam_riding_saddle_helpers_read_the_saddle_slot() {
        let mut world = MemoryWorld::new();
        let pig = world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
        let mut players = world.memory_players().clone();
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: pig,
        };
        // M11d RD: the pig is saddleable now.
        assert!(is_saddleable(&cx));
        assert!(!is_saddled(cx.mob()));
        assert!(equip_saddle(&mut cx));
        assert!(is_saddled(cx.mob()));
        // A saddled mob takes no second saddle.
        assert!(!equip_saddle(&mut cx));
        // A baby is never saddleable.
        cx.mob_mut().mob.ageable = Some(crate::entity::mob::state::AgeableState {
            age: -1,
            ..Default::default()
        });
        assert!(!is_saddleable(&cx));
    }
}
