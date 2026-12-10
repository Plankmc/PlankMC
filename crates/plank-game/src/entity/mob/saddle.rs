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
    let mob = cx.mob();
    !mob.is_baby() && mob.living.health > 0.0 && kinds::can_use_saddle(mob)
}

/// `Saddleable.equipSaddle`: writes a saddle into the saddle slot and plays the saddle sound.
/// Whether it equipped: only a saddleable, unsaddled mob.
pub fn equip_saddle(cx: &mut MobCtx<'_>) -> bool {
    if is_saddled(cx.mob()) || !is_saddleable(cx) {
        return false;
    }
    let Some(saddle) = saddle_item() else {
        return false;
    };
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Saddle, ItemStack::of(saddle, 1));
    // The shared saddle sound; a kind with its own (horse, strider) refines it later.
    if let Some(sound) = sound_id("minecraft:entity.pig.saddle") {
        cx.sound(sound, 1.0, 1.0);
    }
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
        // The neutral kind hook allows no saddle yet.
        assert!(!is_saddleable(&cx));
        assert!(!is_saddled(cx.mob()));
        assert!(!equip_saddle(&mut cx));
        // A saddle already in the slot is seen (loot, spawn NBT or a later kind's equip).
        cx.mob_mut().mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(saddle_item().unwrap(), 1),
        );
        assert!(is_saddled(cx.mob()));
        // A baby is never saddleable.
        cx.mob_mut().mob.ageable = Some(crate::entity::mob::state::AgeableState {
            age: -1,
            ..Default::default()
        });
        assert!(!is_saddleable(&cx));
    }
}
