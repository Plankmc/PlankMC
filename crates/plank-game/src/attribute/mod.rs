//! Attributes (M10 design D21): the definitions from the data probe ([`definitions`]), the
//! per-entity map of instances with modifiers in vanilla's three operations ([`map`]) and the
//! modifiers equipment gives per slot group ([`equipment`]).
//!
//! W0 stub: the types and the stub codec; values are the definitions' defaults. AT (W1)
//! fills the rules and replaces the three-attribute model of the application's tracker.

pub mod definitions;
pub mod equipment;
pub mod map;

/// `AttributeModifier.Operation`, in vanilla's application order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Operation {
    /// `ADD_VALUE`.
    AddValue,
    /// `ADD_MULTIPLIED_BASE`.
    AddMultipliedBase,
    /// `ADD_MULTIPLIED_TOTAL`.
    AddMultipliedTotal,
}

impl Operation {
    /// The wire and NBT id.
    pub const fn id(self) -> i32 {
        match self {
            Self::AddValue => 0,
            Self::AddMultipliedBase => 1,
            Self::AddMultipliedTotal => 2,
        }
    }
}

/// `AttributeModifier`: an id, an amount and an operation.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeModifier {
    /// The modifier id (`minecraft:sprinting`, `minecraft:base_attack_damage`, ...).
    pub id: String,
    /// The amount.
    pub amount: f64,
    /// The operation.
    pub operation: Operation,
}
