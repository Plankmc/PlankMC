//! `equippable` and related wearable data.

use plank_types::Identifier;

use crate::components::deep::{named_enum, sound};
use crate::components::records::SoundHolder;
use crate::components::scalar::OutOfRange;
use crate::record;
use crate::registry::{EntityTypes, HolderSet};
use crate::wire::{Bool, Opt, Reader, Same, Str, WireAs, Writer};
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
        pub equip_sound: Option<SoundHolder> => vdef "equip_sound" = sound("item.armor.equip_generic"),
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
        pub shearing_sound: Option<SoundHolder> => vdef "shearing_sound" = sound("item.shears.snip"),
    }
}
/// The equip sound: optional on 26.4's wire, a bare holder on 26.3's.
struct EquipSound;

impl WireAs<Option<SoundHolder>> for EquipSound {
    fn write(value: &Option<SoundHolder>, w: &mut Writer<'_>) -> crate::codec::Result<()> {
        super::write_optional_sound(value.as_ref(), &sound("item.armor.equip_generic"), w)
    }

    fn read(r: &mut Reader<'_>) -> crate::codec::Result<Option<SoundHolder>> {
        super::read_optional_sound(r)
    }
}

/// The shearing sound: optional on 26.4's wire, a bare holder on 26.3's.
struct ShearingSound;

impl WireAs<Option<SoundHolder>> for ShearingSound {
    fn write(value: &Option<SoundHolder>, w: &mut Writer<'_>) -> crate::codec::Result<()> {
        super::write_optional_sound(value.as_ref(), &sound("item.shears.snip"), w)
    }

    fn read(r: &mut Reader<'_>) -> crate::codec::Result<Option<SoundHolder>> {
        super::read_optional_sound(r)
    }
}

wire_record!(Equippable {
    slot: Same,
    equip_sound: EquipSound,
    asset_id: Opt<Str>,
    camera_overlay: Opt<Str>,
    allowed_entities: Opt<Same>,
    dispensable: Bool,
    swappable: Bool,
    damage_on_hurt: Bool,
    equip_on_interact: Bool,
    can_be_sheared: Bool,
    shearing_sound: ShearingSound,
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

    fn sample() -> Equippable {
        Equippable {
            slot: EquipmentSlot::Head,
            equip_sound: Some(sound("item.armor.equip_generic")),
            asset_id: None,
            camera_overlay: None,
            allowed_entities: None,
            dispensable: true,
            swappable: false,
            damage_on_hurt: true,
            equip_on_interact: false,
            can_be_sheared: false,
            shearing_sound: Some(sound("item.shears.snip")),
        }
    }

    #[test]
    fn equippable_sounds_are_optional_in_26_4() {
        use crate::wire::{Reader, Wire, WireAs, Writer};

        let value = sample();
        let mut equip = Vec::new();
        Opt::<Same>::write(&value.equip_sound, &mut Writer::new(&mut equip)).unwrap();
        let mut shear = Vec::new();
        Opt::<Same>::write(&value.shearing_sound, &mut Writer::new(&mut shear)).unwrap();
        // slot head; each sound is an optional holder (presence, then holder); three absent
        // optional fields; five flags.
        let mut expected = vec![4];
        expected.extend(&equip);
        expected.extend([0, 0, 0, 1, 0, 1, 0, 0]);
        expected.extend(&shear);

        let mut reader = Reader::new(&expected);
        let read = Equippable::read(&mut reader).unwrap();
        assert!(reader.is_empty(), "{read:?} leaves bytes over");
        assert_eq!(read, value);
        let mut out = Vec::new();
        read.write(&mut Writer::new(&mut out)).unwrap();
        assert_eq!(out, expected);

        // Absent stays absent: a false presence byte, not a default sound.
        let mut absent = sample();
        absent.equip_sound = None;
        absent.shearing_sound = None;
        let mut out = Vec::new();
        absent.write(&mut Writer::new(&mut out)).unwrap();
        assert_eq!(out, [4, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0]);
        let mut reader = Reader::new(&out);
        assert_eq!(Equippable::read(&mut reader).unwrap(), absent);
        assert!(reader.is_empty());
    }

    #[test]
    fn equippable_sounds_are_bare_in_26_3() {
        use plank_data::GameVersion;

        use crate::registry::IdTranslation;
        use crate::wire::{Reader, Wire, WireAs, Writer};

        let value = sample();
        let translation = IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3);
        let mut equip = Vec::new();
        Same::write(
            value.equip_sound.as_ref().unwrap(),
            &mut Writer::with_translation(&mut equip, translation),
        )
        .unwrap();
        let mut shear = Vec::new();
        Same::write(
            value.shearing_sound.as_ref().unwrap(),
            &mut Writer::with_translation(&mut shear, translation),
        )
        .unwrap();
        // 26.3: both sounds are bare holders.
        let mut expected = vec![4];
        expected.extend(&equip);
        expected.extend([0, 0, 0, 1, 0, 1, 0, 0]);
        expected.extend(&shear);

        let canonical = IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4);
        let mut reader = Reader::with_translation(&expected, canonical);
        let read = Equippable::read(&mut reader).unwrap();
        assert!(reader.is_empty(), "{read:?} leaves bytes over");
        assert_eq!(read, value);
        let mut out = Vec::new();
        read.write(&mut Writer::with_translation(&mut out, translation))
            .unwrap();
        assert_eq!(out, expected, "26.3 bytes must not change");
    }

    #[test]
    fn equippable_data_defaults_follow_the_version() {
        use plank_data::GameVersion;

        let absent = json!({"slot": "head"});
        let present = json!({
            "slot": "head",
            "equip_sound": "minecraft:item.armor.equip_generic",
            "shearing_sound": "minecraft:item.shears.snip"
        });
        plank_data::game_data::with_version(GameVersion::V26_3, || {
            let value = Equippable::decode(&JsonOps, &absent).unwrap();
            assert!(value.equip_sound.is_some(), "26.3 fills the default");
            assert!(value.shearing_sound.is_some(), "26.3 fills the default");
            let value = Equippable::decode(&JsonOps, &present).unwrap();
            assert!(value.equip_sound.is_some() && value.shearing_sound.is_some());
        });
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let value = Equippable::decode(&JsonOps, &absent).unwrap();
            assert_eq!(value.equip_sound, None, "26.4 leaves it empty");
            assert_eq!(value.shearing_sound, None, "26.4 leaves it empty");
            let value = Equippable::decode(&JsonOps, &present).unwrap();
            assert!(value.equip_sound.is_some() && value.shearing_sound.is_some());
        });
    }
}
