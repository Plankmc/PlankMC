//! Attributes (M10 design D21): the definitions from the data probe ([`definitions`]), the
//! per-entity map of instances with modifiers in vanilla's three operations ([`map`]), the
//! modifiers equipment gives per slot group ([`equipment`]) and the player's own modifiers
//! (sprinting, the creative-mode ranges; [`player`]).

pub mod definitions;
pub mod equipment;
pub mod map;
pub mod player;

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
    /// Every operation, in application order.
    pub const ALL: [Self; 3] = [
        Self::AddValue,
        Self::AddMultipliedBase,
        Self::AddMultipliedTotal,
    ];

    /// The wire and NBT id.
    pub const fn id(self) -> i32 {
        match self {
            Self::AddValue => 0,
            Self::AddMultipliedBase => 1,
            Self::AddMultipliedTotal => 2,
        }
    }

    /// The operation with wire id `id`.
    pub const fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::AddValue),
            1 => Some(Self::AddMultipliedBase),
            2 => Some(Self::AddMultipliedTotal),
            _ => None,
        }
    }

    /// The serialized name (NBT, commands).
    pub const fn name(self) -> &'static str {
        match self {
            Self::AddValue => "add_value",
            Self::AddMultipliedBase => "add_multiplied_base",
            Self::AddMultipliedTotal => "add_multiplied_total",
        }
    }

    /// The operation named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.name() == name)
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

impl AttributeModifier {
    /// A modifier.
    pub fn new(id: impl Into<String>, amount: f64, operation: Operation) -> Self {
        Self {
            id: id.into(),
            amount,
            operation,
        }
    }
}
