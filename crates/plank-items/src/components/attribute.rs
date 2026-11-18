//! Attribute modifiers (`attribute_modifiers`).

use plank_types::Identifier;

use crate::codec::{Codec, Error, MapReader, MapWriter, Result};
use crate::components::deep::named_enum;
use crate::components::scalar::OutOfRange;
use crate::components::text::Text;
use crate::ops::Ops;
use crate::registry::{Attributes, Ref};
use crate::wire::{Reader, Same, Str, Wire, Writer};
use crate::wire_record;

named_enum! {
    /// How a modifier combines with the attribute value (vanilla `AttributeModifier.Operation`).
    pub enum AttributeOperation (OutOfRange::Zero) {
        AddValue = 0, "add_value";
        AddMultipliedBase = 1, "add_multiplied_base";
        AddMultipliedTotal = 2, "add_multiplied_total";
    }
}

named_enum! {
    /// The slots a modifier is active in (vanilla `EquipmentSlotGroup`).
    pub enum EquipmentSlotGroup (OutOfRange::Zero) {
        Any = 0, "any";
        Mainhand = 1, "mainhand";
        Offhand = 2, "offhand";
        Hand = 3, "hand";
        Feet = 4, "feet";
        Legs = 5, "legs";
        Chest = 6, "chest";
        Head = 7, "head";
        Armor = 8, "armor";
        Body = 9, "body";
        Saddle = 10, "saddle";
    }
}

/// How a modifier shows in the tooltip (vanilla `ItemAttributeModifiers.Display`, dispatched on
/// `type`).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum AttributeDisplay {
    /// `default`: the usual line.
    #[default]
    Default,
    /// `hidden`: no line.
    Hidden,
    /// `override`: this text instead.
    Override(Box<Text>),
}

impl AttributeDisplay {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Hidden => "hidden",
            Self::Override(_) => "override",
        }
    }
}

impl Codec for AttributeDisplay {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.raw("type", ops.create_string(self.kind()));
        if let Self::Override(text) = self {
            w.req("value", text)?;
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let kind: String = r.req("type")?;
        Ok(match kind.as_str() {
            "default" => Self::Default,
            "hidden" => Self::Hidden,
            "override" => Self::Override(Box::new(r.req("value")?)),
            other => return Err(Error::invalid(format!("unknown element name: {other}"))),
        })
    }
}

impl Wire for AttributeDisplay {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Default => w.var_int(0),
            Self::Hidden => w.var_int(1),
            Self::Override(text) => {
                w.var_int(2);
                text.write(w)?;
            }
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        // `ByIdMap.continuous` with the zero strategy: unknown ids are `default`.
        Ok(match r.var_int()? {
            1 => Self::Hidden,
            2 => Self::Override(Box::new(Text::read(r)?)),
            _ => Self::Default,
        })
    }
}

/// One entry of `attribute_modifiers`: an attribute, a modifier and where it applies.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeEntry {
    /// The attribute.
    pub attribute: Ref<Attributes>,
    /// The modifier id (unique per attribute).
    pub id: Identifier,
    /// The amount.
    pub amount: f64,
    /// The operation.
    pub operation: AttributeOperation,
    /// The slots it is active in.
    pub slot: EquipmentSlotGroup,
    /// The tooltip display.
    pub display: AttributeDisplay,
}

impl Codec for AttributeEntry {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.req("type", &self.attribute)?;
        w.req("id", &self.id)?;
        w.req("amount", &self.amount)?;
        w.req("operation", &self.operation)?;
        w.def("slot", &self.slot, &EquipmentSlotGroup::Any)?;
        w.def("display", &self.display, &AttributeDisplay::Default)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        Ok(Self {
            attribute: r.req("type")?,
            id: r.req("id")?,
            amount: r.req("amount")?,
            operation: r.req("operation")?,
            slot: r.def("slot", EquipmentSlotGroup::Any)?,
            display: r.def("display", AttributeDisplay::Default)?,
        })
    }
}

/// The modifier fields on the wire: `Identifier`, `DOUBLE`, operation id.
struct Amount;

impl crate::wire::WireAs<f64> for Amount {
    fn write(value: &f64, w: &mut Writer<'_>) -> Result<()> {
        w.f64(*value);
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<f64> {
        r.f64()
    }
}

wire_record!(AttributeEntry {
    attribute: Same,
    id: Str,
    amount: Amount,
    operation: Same,
    slot: Same,
    display: Same,
});

/// `attribute_modifiers`: a plain list of entries.
pub type ItemAttributeModifiers = Vec<AttributeEntry>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn attribute_entries_round_trip() {
        round_trip::<AttributeEntry>(&json!({
            "amount": -1.0, "display": {"type": "hidden"},
            "id": "minecraft:waypoint_transmit_range_hide", "operation": "add_multiplied_total",
            "slot": "head", "type": "minecraft:waypoint_transmit_range"
        }));
        round_trip::<AttributeEntry>(&json!({
            "amount": 2.0, "id": "minecraft:armor.helmet", "operation": "add_value",
            "type": "minecraft:armor", "display": {"type": "override", "value": "x"}
        }));
        assert!(
            AttributeEntry::decode(
                &JsonOps,
                &json!({"amount": 1.0, "id": "a", "operation": "nope", "type": "minecraft:armor"})
            )
            .is_err()
        );
    }
}
