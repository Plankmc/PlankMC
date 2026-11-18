//! Enumerations written by name on disk and by id on the wire (vanilla `StringRepresentable`
//! codecs with `ByteBufCodecs.idMapper` stream codecs), and the enum-valued component types.

use crate::codec::{Codec, Error, Result};
use crate::ops::Ops;
use crate::wire::{Reader, Wire, Writer};

/// What an id outside the known range decodes to on the wire (vanilla `ByIdMap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutOfRange {
    /// The first value.
    Zero,
    /// The nearest end.
    Clamp,
    /// Modulo the number of values.
    Wrap,
    /// A sparse id map: unknown ids give the value at this index.
    Default(usize),
}

/// The names and wire ids of an enumeration, indexed by declaration order.
#[derive(Debug)]
pub struct EnumTable {
    /// Serialized names.
    pub names: &'static [&'static str],
    /// Wire ids.
    pub ids: &'static [i32],
    /// Decoding of unknown wire ids.
    pub out_of_range: OutOfRange,
}

impl EnumTable {
    /// The index of a serialized name.
    pub fn index_of_name(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| *n == name)
    }

    /// The index a wire id decodes to (never fails, like vanilla's id maps).
    pub fn index_of_id(&self, id: i32) -> usize {
        if let Some(i) = self.ids.iter().position(|v| *v == id) {
            return i;
        }
        let n = self.names.len();
        let last = i32::try_from(n).unwrap_or(i32::MAX) - 1;
        match self.out_of_range {
            OutOfRange::Zero => 0,
            OutOfRange::Clamp => usize::try_from(id.clamp(0, last)).unwrap_or(0),
            OutOfRange::Wrap => usize::try_from(id.rem_euclid(last + 1)).unwrap_or(0),
            OutOfRange::Default(i) => i,
        }
    }

    /// Encodes the value at `index` by name.
    pub fn encode<O: Ops>(&self, index: usize, ops: &O) -> Result<O::Value> {
        self.names
            .get(index)
            .map(|name| ops.create_string(name))
            .ok_or_else(|| Error::invalid(format!("enum index {index} out of range")))
    }

    /// Decodes a name.
    pub fn decode<O: Ops>(&self, ops: &O, value: &O::Value) -> Result<usize> {
        let name = ops
            .get_string(value)
            .ok_or_else(|| Error::invalid("expected an enum name"))?;
        self.index_of_name(name)
            .ok_or_else(|| Error::invalid(format!("unknown element name: {name}")))
    }

    /// Writes the wire id of the value at `index`.
    pub fn write(&self, index: usize, w: &mut Writer<'_>) -> Result<()> {
        let id = self
            .ids
            .get(index)
            .ok_or_else(|| Error::invalid(format!("enum index {index} out of range")))?;
        w.var_int(*id);
        Ok(())
    }

    /// Reads a wire id.
    pub fn read(&self, r: &mut Reader<'_>) -> Result<usize> {
        Ok(self.index_of_id(r.var_int()?))
    }
}

/// Declares an enumeration with its [`EnumTable`], [`Codec`] and [`Wire`] implementations.
macro_rules! string_enum {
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
            pub const TABLE: EnumTable = EnumTable {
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

            /// The value at a declaration index.
            pub fn from_index(index: usize) -> Option<Self> {
                Self::ALL.get(index).copied()
            }
        }

        impl Codec for $name {
            fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
                Self::TABLE.encode(*self as usize, ops)
            }

            fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
                let index = Self::TABLE.decode(ops, value)?;
                Ok(Self::ALL[index])
            }
        }

        impl Wire for $name {
            fn write(&self, w: &mut Writer<'_>) -> Result<()> {
                Self::TABLE.write(*self as usize, w)
            }

            fn read(r: &mut Reader<'_>) -> Result<Self> {
                let index = Self::TABLE.read(r)?;
                Ok(Self::ALL[index])
            }
        }
    };
}

string_enum! {
    /// `rarity`.
    pub enum Rarity (OutOfRange::Zero) {
        Common = 0, "common";
        Uncommon = 1, "uncommon";
        Rare = 2, "rare";
        Epic = 3, "epic";
    }
}

string_enum! {
    /// The 16 dye colors (`dye`, `base_color`, collars, sheep, shulker, cushion, fish colors,
    /// sign text color).
    pub enum DyeColor (OutOfRange::Zero) {
        White = 0, "white";
        Orange = 1, "orange";
        Magenta = 2, "magenta";
        LightBlue = 3, "light_blue";
        Yellow = 4, "yellow";
        Lime = 5, "lime";
        Pink = 6, "pink";
        Gray = 7, "gray";
        LightGray = 8, "light_gray";
        Cyan = 9, "cyan";
        Purple = 10, "purple";
        Blue = 11, "blue";
        Brown = 12, "brown";
        Green = 13, "green";
        Red = 14, "red";
        Black = 15, "black";
    }
}

string_enum! {
    /// The swing animation of `attack_animation` and `interact_animation`.
    pub enum SwingType (OutOfRange::Zero) {
        None = 0, "none";
        Whack = 1, "whack";
        Stab = 2, "stab";
    }
}

string_enum! {
    /// `map_post_processing` (transient: wire only).
    pub enum MapPostProcessing (OutOfRange::Zero) {
        Lock = 0, "lock";
        Scale = 1, "scale";
    }
}

string_enum! {
    /// `fox/variant`.
    pub enum FoxVariant (OutOfRange::Zero) {
        Red = 0, "red";
        Snow = 1, "snow";
    }
}

string_enum! {
    /// `salmon/size`.
    pub enum SalmonSize (OutOfRange::Clamp) {
        Small = 0, "small";
        Medium = 1, "medium";
        Large = 2, "large";
    }
}

string_enum! {
    /// `parrot/variant`.
    pub enum ParrotVariant (OutOfRange::Clamp) {
        RedBlue = 0, "red_blue";
        Blue = 1, "blue";
        Green = 2, "green";
        YellowBlue = 3, "yellow_blue";
        Gray = 4, "gray";
    }
}

string_enum! {
    /// `tropical_fish/pattern` (wire id: base shape | index << 8).
    pub enum TropicalFishPattern (OutOfRange::Default(0)) {
        Kob = 0, "kob";
        Sunstreak = 256, "sunstreak";
        Snooper = 512, "snooper";
        Dasher = 768, "dasher";
        Brinely = 1024, "brinely";
        Spotty = 1280, "spotty";
        Flopper = 1, "flopper";
        Stripey = 257, "stripey";
        Glitter = 513, "glitter";
        Blockfish = 769, "blockfish";
        Betty = 1025, "betty";
        Clayfish = 1281, "clayfish";
    }
}

string_enum! {
    /// `mooshroom/variant`.
    pub enum MooshroomVariant (OutOfRange::Clamp) {
        Red = 0, "red";
        Brown = 1, "brown";
    }
}

string_enum! {
    /// `rabbit/variant`.
    pub enum RabbitVariant (OutOfRange::Default(0)) {
        Brown = 0, "brown";
        White = 1, "white";
        Black = 2, "black";
        WhiteSplotched = 3, "white_splotched";
        Gold = 4, "gold";
        Salt = 5, "salt";
        Evil = 99, "evil";
    }
}

string_enum! {
    /// `horse/variant`.
    pub enum HorseVariant (OutOfRange::Wrap) {
        White = 0, "white";
        Creamy = 1, "creamy";
        Chestnut = 2, "chestnut";
        Brown = 3, "brown";
        Black = 4, "black";
        Gray = 5, "gray";
        DarkBrown = 6, "dark_brown";
    }
}

string_enum! {
    /// `llama/variant`.
    pub enum LlamaVariant (OutOfRange::Clamp) {
        Creamy = 0, "creamy";
        White = 1, "white";
        Brown = 2, "brown";
        Gray = 3, "gray";
    }
}

string_enum! {
    /// `axolotl/variant`.
    pub enum AxolotlVariant (OutOfRange::Zero) {
        Lucy = 0, "lucy";
        Wild = 1, "wild";
        Gold = 2, "gold";
        Cyan = 3, "cyan";
        Blue = 4, "blue";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn enums_use_names_on_disk_and_ids_on_the_wire() {
        assert_eq!(
            DyeColor::LightBlue.encode(&JsonOps).ok(),
            Some(json!("light_blue"))
        );
        assert_eq!(
            DyeColor::decode(&JsonOps, &json!("black")).ok(),
            Some(DyeColor::Black)
        );
        assert!(DyeColor::decode(&JsonOps, &json!("violet")).is_err());
        let mut out = Vec::new();
        assert!(
            TropicalFishPattern::Glitter
                .write(&mut Writer::new(&mut out))
                .is_ok()
        );
        assert_eq!(out, [0x81, 0x04]);
        assert_eq!(
            TropicalFishPattern::read(&mut Reader::new(&out)).ok(),
            Some(TropicalFishPattern::Glitter)
        );
    }

    #[test]
    fn out_of_range_ids_follow_vanilla() {
        assert_eq!(SalmonSize::TABLE.index_of_id(7), 2);
        assert_eq!(SalmonSize::TABLE.index_of_id(-3), 0);
        assert_eq!(HorseVariant::TABLE.index_of_id(8), 1);
        assert_eq!(RabbitVariant::TABLE.index_of_id(42), 0);
        assert_eq!(RabbitVariant::TABLE.index_of_id(99), 6);
        assert_eq!(DyeColor::TABLE.index_of_id(16), 0);
    }
}
