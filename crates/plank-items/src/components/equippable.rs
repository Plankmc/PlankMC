//! `equippable` and related wearable data.

use plank_types::Identifier;

use crate::components::deep::{named_enum, sound};
use crate::components::records::SoundHolder;
use crate::components::scalar::OutOfRange;
use crate::record;
use crate::registry::{EntityTypes, HolderSet};
use crate::wire::{Bool, Opt, Same, Str};
use crate::wire_record;

named_enum! {
    /// An equipment slot (vanilla `EquipmentSlot`; the wire id is the slot's own id, not the
    /// declaration order).
    pub enum EquipmentSlot (OutOfRange::Zero) {
        Mainhand = 0, "mainhand";
        Offhand = 5, "offhand";
        Feet = 1, "feet";
        Legs = 2, "legs";
        Chest = 3, "chest";
        Head = 4, "head";
        Body = 6, "body";
        Saddle = 7, "saddle";
    }
}

impl EquipmentSlot {
    /// The slot's id (also its `set_equipment` ordinal).
    pub fn id(self) -> i32 {
        Self::TABLE.ids[self as usize]
    }
}

record! {
    /// `equippable`: the item can be worn in a slot.
    pub struct Equippable {
        /// The slot.
        pub slot: EquipmentSlot => req "slot",
        /// Sound played when equipped.
        pub equip_sound: SoundHolder => def "equip_sound" = sound("item.armor.equip_generic"),
        /// The equipment asset rendered (a key of `minecraft:equipment_asset`).
        pub asset_id: Option<Identifier> => opt "asset_id",
        /// Overlay texture shown while worn on the head.
        pub camera_overlay: Option<Identifier> => opt "camera_overlay",
        /// Entities that may wear it (all when absent).
        pub allowed_entities: Option<HolderSet<EntityTypes>> => opt "allowed_entities",
        /// Whether a dispenser can equip it.
        pub dispensable: bool => def "dispensable" = true,
        /// Whether it can be swapped by using it.
        pub swappable: bool => def "swappable" = true,
        /// Whether it loses durability when the wearer is hurt.
        pub damage_on_hurt: bool => def "damage_on_hurt" = true,
        /// Whether using it on an entity equips it.
        pub equip_on_interact: bool => def "equip_on_interact" = false,
        /// Whether shears remove it from an entity.
        pub can_be_sheared: bool => def "can_be_sheared" = false,
        /// Sound played when sheared off.
        pub shearing_sound: SoundHolder => def "shearing_sound" = sound("item.shears.snip"),
    }
}
wire_record!(Equippable {
    slot: Same,
    equip_sound: Same,
    asset_id: Opt<Str>,
    camera_overlay: Opt<Str>,
    allowed_entities: Opt<Same>,
    dispensable: Bool,
    swappable: Bool,
    damage_on_hurt: Bool,
    equip_on_interact: Bool,
    can_be_sheared: Bool,
    shearing_sound: Same,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Codec;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use crate::wire::{Reader, Wire};
    use serde_json::json;

    #[test]
    fn equippables_round_trip() {
        round_trip::<Equippable>(
            &json!({"camera_overlay": "minecraft:misc/pumpkinblur", "slot": "head", "swappable": false}),
        );
        round_trip::<Equippable>(&json!({
            "allowed_entities": ["minecraft:llama", "minecraft:trader_llama"],
            "asset_id": "minecraft:white_carpet", "can_be_sheared": true,
            "equip_sound": "minecraft:entity.llama.swag",
            "shearing_sound": "minecraft:item.llama_carpet.unequip", "slot": "body"
        }));
        assert!(Equippable::decode(&JsonOps, &json!({"slot": "tail"})).is_err());
        assert_eq!(EquipmentSlot::Offhand.id(), 5);
        assert_eq!(
            EquipmentSlot::read(&mut Reader::new(&[5])).ok(),
            Some(EquipmentSlot::Offhand)
        );
        assert_eq!(
            EquipmentSlot::read(&mut Reader::new(&[9])).ok(),
            Some(EquipmentSlot::Mainhand)
        );
    }
}
