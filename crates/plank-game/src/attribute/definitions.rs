//! Attribute definitions (M10 design D21, D44): default, min, max, syncable and sentiment per
//! attribute, from the data probe (`plank-data`'s attribute table, W0-A).
//!
//! W0 stub: a small fallback table of the defaults the stubs need; AT (W1) reads the probe.

/// The player's attributes the stubs read, by key.
pub mod names {
    /// `minecraft:max_health`.
    pub const MAX_HEALTH: &str = "minecraft:max_health";
    /// `minecraft:max_absorption`.
    pub const MAX_ABSORPTION: &str = "minecraft:max_absorption";
    /// `minecraft:movement_speed`.
    pub const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
    /// `minecraft:attack_damage`.
    pub const ATTACK_DAMAGE: &str = "minecraft:attack_damage";
    /// `minecraft:attack_speed`.
    pub const ATTACK_SPEED: &str = "minecraft:attack_speed";
    /// `minecraft:attack_knockback`.
    pub const ATTACK_KNOCKBACK: &str = "minecraft:attack_knockback";
    /// `minecraft:armor`.
    pub const ARMOR: &str = "minecraft:armor";
    /// `minecraft:armor_toughness`.
    pub const ARMOR_TOUGHNESS: &str = "minecraft:armor_toughness";
    /// `minecraft:knockback_resistance`.
    pub const KNOCKBACK_RESISTANCE: &str = "minecraft:knockback_resistance";
    /// `minecraft:block_interaction_range`.
    pub const BLOCK_INTERACTION_RANGE: &str = "minecraft:block_interaction_range";
    /// `minecraft:entity_interaction_range`.
    pub const ENTITY_INTERACTION_RANGE: &str = "minecraft:entity_interaction_range";
    /// `minecraft:safe_fall_distance`.
    pub const SAFE_FALL_DISTANCE: &str = "minecraft:safe_fall_distance";
    /// `minecraft:fall_damage_multiplier`.
    pub const FALL_DAMAGE_MULTIPLIER: &str = "minecraft:fall_damage_multiplier";
}

/// One attribute's definition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttributeDefinition {
    /// The key.
    pub name: &'static str,
    /// The default value.
    pub default: f64,
    /// The minimum (`RangedAttribute`).
    pub min: f64,
    /// The maximum.
    pub max: f64,
    /// `isClientSyncable`.
    pub syncable: bool,
}

/// The definition of the attribute `name`.
pub fn definition(name: &str) -> Option<AttributeDefinition> {
    let _ = name;
    None
}

/// The value an entity has for `name` with no instance or modifier: the player supplier's
/// base for the attributes of [`names`], otherwise 0.
pub fn default_value(name: &str) -> f64 {
    match name {
        names::MAX_HEALTH => 20.0,
        names::MOVEMENT_SPEED => f64::from(0.1_f32),
        names::ATTACK_DAMAGE | names::FALL_DAMAGE_MULTIPLIER => 1.0,
        names::ATTACK_SPEED => 4.0,
        names::BLOCK_INTERACTION_RANGE => 4.5,
        names::ENTITY_INTERACTION_RANGE | names::SAFE_FALL_DISTANCE => 3.0,
        _ => 0.0,
    }
}
