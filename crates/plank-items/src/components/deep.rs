//! Deeply structured types (`blocks_attacks`, weapons, banners, trims, ...).
//!
//! Also the `named_enum!` helper the other modules of this group use for small enumerations
//! written by name on disk and by id on the wire, and `sound` for sound defaults.

use plank_types::Identifier;

use crate::codec::{Result, check_float, check_int, check_positive_float};
use crate::components::records::{SoundHolder, TrimMaterialDirect};
use crate::components::scalar::DyeColor;
use crate::components::text::Text;
use crate::record;
use crate::registry::{
    BannerPatterns, DamageTypes, Holder, HolderSet, LegacyDirect, Ref, SoundEvents, TrimMaterials,
    TrimPatterns,
};
use crate::wire::{Bool, Float, List, Opt, Same, Str, VarInt};
use crate::wire_record;

/// Declares an enumeration written by name on disk and by id on the wire (vanilla
/// `StringRepresentable` codecs with `ByteBufCodecs.idMapper` stream codecs), with an
/// [`EnumTable`](crate::components::scalar::EnumTable), a [`Codec`](crate::codec::Codec) and a
/// [`Wire`](crate::wire::Wire).
macro_rules! named_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident ($oob:expr) {
            $( $(#[$vmeta:meta])* $variant:ident = $id:literal, $text:literal; )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[allow(missing_docs)] // variants are named after their serialized names
        $vis enum $name {
            $( $(#[$vmeta])* $variant, )*
        }

        impl $name {
            /// Names, wire ids and the out-of-range rule.
            pub const TABLE: $crate::components::scalar::EnumTable =
                $crate::components::scalar::EnumTable {
                    names: &[$($text),*],
                    ids: &[$($id),*],
                    out_of_range: $oob,
                };

            /// Every value in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The serialized name.
            pub fn name(self) -> &'static str {
                Self::TABLE.names[self as usize]
            }
        }

        impl $crate::codec::Codec for $name {
            fn encode<O: $crate::ops::Ops>(&self, ops: &O) -> $crate::codec::Result<O::Value> {
                Self::TABLE.encode(*self as usize, ops)
            }

            fn decode<O: $crate::ops::Ops>(
                ops: &O,
                value: &O::Value,
            ) -> $crate::codec::Result<Self> {
                let index = Self::TABLE.decode(ops, value)?;
                Ok(Self::ALL[index])
            }
        }

        impl $crate::wire::Wire for $name {
            fn write(&self, w: &mut $crate::wire::Writer<'_>) -> $crate::codec::Result<()> {
                Self::TABLE.write(*self as usize, w)
            }

            fn read(r: &mut $crate::wire::Reader<'_>) -> $crate::codec::Result<Self> {
                let index = Self::TABLE.read(r)?;
                Ok(Self::ALL[index])
            }
        }
    };
}
pub(crate) use named_enum;

/// A built-in sound event by name, as a reference holder (record defaults).
pub(crate) fn sound(name: &str) -> SoundHolder {
    Holder::Reference(
        Ref::<SoundEvents>::from_name(name)
            .or_else(|| Ref::from_id(0))
            .unwrap_or_else(|| unreachable!("the sound event registry is empty")),
    )
}

// =============================================================================================
// Weapons
// =============================================================================================

fn check_weapon(v: &Weapon) -> Result<()> {
    check_int(v.item_damage_per_attack, 0, i32::MAX).map_err(|e| e.at("item_damage_per_attack"))?;
    check_float(v.disable_blocking_for_seconds, 0.0, f32::MAX)
        .map_err(|e| e.at("disable_blocking_for_seconds"))
}

record! {
    /// `weapon`: durability cost of attacks and shield disabling.
    pub struct Weapon {
        /// Durability lost per attack (non-negative).
        pub item_damage_per_attack: i32 => def "item_damage_per_attack" = 1,
        /// Seconds a hit shield stays disabled (non-negative).
        pub disable_blocking_for_seconds: f32 => def "disable_blocking_for_seconds" = 0.0,
    }
    check = check_weapon;
}
wire_record!(Weapon {
    item_damage_per_attack: VarInt,
    disable_blocking_for_seconds: Float,
});

record! {
    /// `piercing_weapon`: a spear's piercing attack.
    pub struct PiercingWeapon {
        /// Whether hit entities are knocked back.
        pub deals_knockback: bool => def "deals_knockback" = true,
        /// Whether hit entities are dismounted.
        pub dismounts: bool => def "dismounts" = false,
        /// Sound of the attack.
        pub sound: Option<SoundHolder> => opt "sound",
        /// Sound of a hit.
        pub hit_sound: Option<SoundHolder> => opt "hit_sound",
    }
}
wire_record!(PiercingWeapon {
    deals_knockback: Bool,
    dismounts: Bool,
    sound: Opt<Same>,
    hit_sound: Opt<Same>,
});

fn check_condition(v: &KineticCondition) -> Result<()> {
    check_int(v.max_duration_ticks, 0, i32::MAX).map_err(|e| e.at("max_duration_ticks"))
}

record! {
    /// A condition of a [`KineticWeapon`] effect.
    pub struct KineticCondition {
        /// Ticks after which the effect no longer applies (non-negative).
        pub max_duration_ticks: i32 => req "max_duration_ticks",
        /// Minimum speed of the holder.
        pub min_speed: f32 => def "min_speed" = 0.0,
        /// Minimum speed relative to the target.
        pub min_relative_speed: f32 => def "min_relative_speed" = 0.0,
    }
    check = check_condition;
}
wire_record!(KineticCondition {
    max_duration_ticks: VarInt,
    min_speed: Float,
    min_relative_speed: Float,
});

fn check_kinetic(v: &KineticWeapon) -> Result<()> {
    check_int(v.contact_cooldown_ticks, 0, i32::MAX).map_err(|e| e.at("contact_cooldown_ticks"))?;
    check_int(v.delay_ticks, 0, i32::MAX).map_err(|e| e.at("delay_ticks"))
}

record! {
    /// `kinetic_weapon`: a spear's charged attack.
    pub struct KineticWeapon {
        /// Ticks between hits on the same entity (non-negative).
        pub contact_cooldown_ticks: i32 => def "contact_cooldown_ticks" = 10,
        /// Ticks before the attack starts (non-negative).
        pub delay_ticks: i32 => def "delay_ticks" = 0,
        /// When the target is dismounted.
        pub dismount_conditions: Option<KineticCondition> => opt "dismount_conditions",
        /// When the target is knocked back.
        pub knockback_conditions: Option<KineticCondition> => opt "knockback_conditions",
        /// When the target is damaged.
        pub damage_conditions: Option<KineticCondition> => opt "damage_conditions",
        /// Forward movement of the holder.
        pub forward_movement: f32 => def "forward_movement" = 0.0,
        /// Damage multiplier.
        pub damage_multiplier: f32 => def "damage_multiplier" = 1.0,
        /// Sound of the attack.
        pub sound: Option<SoundHolder> => opt "sound",
        /// Sound of a hit.
        pub hit_sound: Option<SoundHolder> => opt "hit_sound",
    }
    check = check_kinetic;
}
wire_record!(KineticWeapon {
    contact_cooldown_ticks: VarInt,
    delay_ticks: VarInt,
    dismount_conditions: Opt<Same>,
    knockback_conditions: Opt<Same>,
    damage_conditions: Opt<Same>,
    forward_movement: Float,
    damage_multiplier: Float,
    sound: Opt<Same>,
    hit_sound: Opt<Same>,
});

// =============================================================================================
// Blocking
// =============================================================================================

fn check_reduction(v: &DamageReduction) -> Result<()> {
    check_positive_float(v.horizontal_blocking_angle).map_err(|e| e.at("horizontal_blocking_angle"))
}

record! {
    /// One damage reduction rule of [`BlocksAttacks`].
    pub struct DamageReduction {
        /// Maximum angle from the facing direction that is blocked (positive).
        pub horizontal_blocking_angle: f32 => def "horizontal_blocking_angle" = 90.0,
        /// The damage types the rule applies to (all when absent).
        pub kind: Option<HolderSet<DamageTypes>> => opt "type",
        /// Damage blocked.
        pub base: f32 => req "base",
        /// Fraction of the damage blocked.
        pub factor: f32 => req "factor",
    }
    check = check_reduction;
}
wire_record!(DamageReduction {
    horizontal_blocking_angle: Float,
    kind: Opt<Same>,
    base: Float,
    factor: Float,
});

impl DamageReduction {
    /// The default rule: block all damage within 90 degrees.
    pub fn full() -> Self {
        Self {
            horizontal_blocking_angle: 90.0,
            kind: None,
            base: 0.0,
            factor: 1.0,
        }
    }
}

fn check_item_damage(v: &ItemDamageFunction) -> Result<()> {
    check_float(v.threshold, 0.0, f32::MAX).map_err(|e| e.at("threshold"))
}

record! {
    /// How much durability blocking costs.
    pub struct ItemDamageFunction {
        /// Minimum damage that costs durability (non-negative).
        pub threshold: f32 => req "threshold",
        /// Base cost.
        pub base: f32 => req "base",
        /// Cost per point of damage.
        pub factor: f32 => req "factor",
    }
    check = check_item_damage;
}
wire_record!(ItemDamageFunction {
    threshold: Float,
    base: Float,
    factor: Float,
});

impl ItemDamageFunction {
    /// The default function.
    pub const DEFAULT: Self = Self {
        threshold: 1.0,
        base: 0.0,
        factor: 1.0,
    };
}

fn check_blocks_attacks(v: &BlocksAttacks) -> Result<()> {
    check_float(v.block_delay_seconds, 0.0, f32::MAX).map_err(|e| e.at("block_delay_seconds"))?;
    check_float(v.disable_cooldown_scale, 0.0, f32::MAX).map_err(|e| e.at("disable_cooldown_scale"))
}

record! {
    /// `blocks_attacks`: the item blocks attacks like a shield.
    pub struct BlocksAttacks {
        /// Seconds before blocking starts (non-negative).
        pub block_delay_seconds: f32 => def "block_delay_seconds" = 0.0,
        /// Scale of the cooldown when disabled (non-negative).
        pub disable_cooldown_scale: f32 => def "disable_cooldown_scale" = 1.0,
        /// Damage reduction rules.
        pub damage_reductions: Vec<DamageReduction>
            => def "damage_reductions" = vec![DamageReduction::full()],
        /// Durability cost.
        pub item_damage: ItemDamageFunction => def "item_damage" = ItemDamageFunction::DEFAULT,
        /// Damage types that bypass the block.
        pub bypassed_by: Option<HolderSet<DamageTypes>> => opt "bypassed_by",
        /// Sound of a block.
        pub block_sound: Option<SoundHolder> => opt "block_sound",
        /// Sound of being disabled.
        pub disabled_sound: Option<SoundHolder> => opt "disabled_sound",
    }
    check = check_blocks_attacks;
}
wire_record!(BlocksAttacks {
    block_delay_seconds: Float,
    disable_cooldown_scale: Float,
    damage_reductions: List<Same>,
    item_damage: Same,
    bypassed_by: Opt<Same>,
    block_sound: Opt<Same>,
    disabled_sound: Opt<Same>,
});

// =============================================================================================
// Trims
// =============================================================================================

record! {
    /// An inline trim pattern (vanilla `TrimPattern` direct form).
    pub struct TrimPatternDirect {
        /// The asset.
        pub asset_id: Identifier => req "asset_id",
        /// Tooltip description.
        pub description: Text => req "description",
        /// Whether the pattern is a decal.
        pub decal: bool => always "decal" = false,
    }
}
wire_record!(TrimPatternDirect {
    asset_id: Str,
    description: Same,
    decal: Bool,
});

impl LegacyDirect for TrimPatternDirect {}

record! {
    /// `trim`: an armor trim.
    pub struct ArmorTrim {
        /// The material.
        pub material: Holder<TrimMaterials, TrimMaterialDirect> => req "material",
        /// The pattern.
        pub pattern: Holder<TrimPatterns, TrimPatternDirect> => req "pattern",
    }
}
wire_record!(ArmorTrim {
    material: Same,
    pattern: Same,
});

// =============================================================================================
// Banners
// =============================================================================================

record! {
    /// An inline banner pattern (vanilla `BannerPattern` direct form).
    pub struct BannerPatternDirect {
        /// The asset.
        pub asset_id: Identifier => req "asset_id",
        /// Translation key of the name.
        pub translation_key: String => req "translation_key",
    }
}
wire_record!(BannerPatternDirect {
    asset_id: Str,
    translation_key: Str,
});

impl LegacyDirect for BannerPatternDirect {}

record! {
    /// One layer of `banner_patterns`.
    pub struct BannerLayer {
        /// The pattern.
        pub pattern: Holder<BannerPatterns, BannerPatternDirect> => req "pattern",
        /// The color.
        pub color: DyeColor => req "color",
    }
}
wire_record!(BannerLayer {
    pattern: Same,
    color: Same,
});

/// `banner_patterns`: the layers of a banner, bottom first (a plain list on disk and on the
/// wire).
pub type BannerPatternLayers = Vec<BannerLayer>;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::codec::Codec;
    use crate::ops::{JsonOps, NbtOps};
    use crate::wire::{Reader, Wire, Writer};
    use serde_json::json;

    /// Decodes `value` from JSON, checks it re-encodes to the same JSON, and round-trips it
    /// through NBT and the wire.
    pub(crate) fn round_trip<T: Codec + Wire + PartialEq + std::fmt::Debug>(
        value: &serde_json::Value,
    ) -> T {
        plank_mojang::testing::install_registries().expect("official server jar");
        let decoded = T::decode(&JsonOps, value);
        assert!(decoded.is_ok(), "{value}: {decoded:?}");
        let decoded = decoded.unwrap();
        assert_eq!(decoded.encode(&JsonOps).ok().as_ref(), Some(value));
        let nbt = decoded.encode(&NbtOps).unwrap();
        assert_eq!(T::decode(&NbtOps, &nbt).ok().as_ref(), Some(&decoded));
        let mut bytes = Vec::new();
        decoded.write(&mut Writer::new(&mut bytes)).unwrap();
        let mut r = Reader::new(&bytes);
        assert_eq!(T::read(&mut r).ok().as_ref(), Some(&decoded));
        assert!(r.is_empty());
        decoded
    }

    #[test]
    fn weapons_and_shields_round_trip() {
        round_trip::<Weapon>(&json!({}));
        round_trip::<Weapon>(
            &json!({"item_damage_per_attack": 2, "disable_blocking_for_seconds": 5.0}),
        );
        round_trip::<PiercingWeapon>(&json!({"sound": "minecraft:item.spear.attack"}));
        round_trip::<KineticWeapon>(&json!({
            "damage_conditions": {"max_duration_ticks": 300, "min_relative_speed": 4.6},
            "delay_ticks": 15
        }));
        round_trip::<BlocksAttacks>(&json!({
            "block_delay_seconds": 0.25,
            "bypassed_by": "#minecraft:bypasses_shield",
            "item_damage": {"base": 1.0, "factor": 1.0, "threshold": 3.0}
        }));
        round_trip::<BlocksAttacks>(&json!({
            "damage_reductions": [{"type": "minecraft:arrow", "base": 1.0, "factor": 0.5}]
        }));
        assert!(Weapon::decode(&JsonOps, &json!({"item_damage_per_attack": -1})).is_err());
        assert_eq!(
            sound("item.armor.equip_generic").encode(&JsonOps).ok(),
            Some(json!("minecraft:item.armor.equip_generic"))
        );
    }

    #[test]
    fn trims_and_banners_round_trip() {
        round_trip::<ArmorTrim>(
            &json!({"material": "minecraft:gold", "pattern": "minecraft:coast"}),
        );
        round_trip::<ArmorTrim>(&json!({
            "material": "minecraft:gold",
            "pattern": {"asset_id": "minecraft:x", "description": "X", "decal": false}
        }));
        round_trip::<BannerLayer>(&json!({"pattern": "minecraft:creeper", "color": "red"}));
        round_trip::<BannerLayer>(&json!({
            "pattern": {"asset_id": "minecraft:x", "translation_key": "k"},
            "color": "black"
        }));
        assert!(ArmorTrim::decode(&JsonOps, &json!({"material": "minecraft:gold"})).is_err());
    }
}
