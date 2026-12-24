//! Attribute definitions (M10 design D21, D44): default, min, max, syncable and sentiment per
//! attribute, from the data probe (`plank-data`'s attribute table, W0-A), and the player's
//! default supplier (`Player.createAttributes`, from the probe's entity types).

/// The player's attribute keys, by name.
pub mod names {
    /// `minecraft:max_health`.
    pub const MAX_HEALTH: &str = "minecraft:max_health";
    /// `minecraft:max_absorption`.
    pub const MAX_ABSORPTION: &str = "minecraft:max_absorption";
    /// `minecraft:movement_speed`.
    pub const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
    /// The locator bar's transmit range.
    pub const WAYPOINT_TRANSMIT_RANGE: &str = "minecraft:waypoint_transmit_range";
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
    /// `minecraft:scale`.
    pub const SCALE: &str = "minecraft:scale";
    /// `minecraft:gravity`.
    pub const GRAVITY: &str = "minecraft:gravity";
    /// `minecraft:sweeping_damage_ratio`.
    pub const SWEEPING_DAMAGE_RATIO: &str = "minecraft:sweeping_damage_ratio";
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

impl AttributeDefinition {
    /// `sanitizeValue`: clamped into the range, NaN becomes the minimum.
    pub fn sanitize(&self, value: f64) -> f64 {
        if value.is_nan() {
            self.min
        } else {
            value.clamp(self.min, self.max)
        }
    }

    fn of(attribute: &'static plank_data::attributes::Attribute) -> Self {
        Self {
            name: attribute.name,
            default: attribute.default,
            min: attribute.min,
            max: attribute.max,
            syncable: attribute.syncable,
        }
    }
}

/// The definition of the attribute `name` (a `minecraft:` key).
pub fn definition(name: &str) -> Option<AttributeDefinition> {
    plank_data::attributes::attribute_named(name).map(AttributeDefinition::of)
}

/// The definition of the attribute with registry id `id`.
pub fn definition_by_id(id: u16) -> Option<AttributeDefinition> {
    plank_data::attributes::attribute(id).map(AttributeDefinition::of)
}

/// The registry id of `name` (`minecraft:attribute`).
pub fn registry_id(name: &str) -> Option<u16> {
    plank_data::attributes::attribute_id(name)
}

/// The player's default supplier (`Player.createAttributes`): `(registry id, base)` pairs.
pub fn player_supplier() -> &'static [(u16, f64)] {
    static SUPPLIER: std::sync::OnceLock<&'static [(u16, f64)]> = std::sync::OnceLock::new();
    SUPPLIER.get_or_init(|| {
        plank_data::entities::entity_type_named("minecraft:player")
            .and_then(|ty| ty.attributes)
            .unwrap_or(&[])
    })
}

/// The value an entity has for `name` with no instance or modifier: the player supplier's
/// base, otherwise the attribute's default, otherwise 0.
pub fn default_value(name: &str) -> f64 {
    plank_data::entities::player_attribute_base(name).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_defaults_from_the_probe() {
        assert_eq!(default_value(names::MAX_HEALTH), 20.0);
        assert_eq!(default_value(names::MOVEMENT_SPEED), f64::from(0.1_f32));
        assert_eq!(default_value(names::ATTACK_DAMAGE), 1.0);
        assert_eq!(default_value(names::ATTACK_SPEED), 4.0);
        assert_eq!(default_value(names::BLOCK_INTERACTION_RANGE), 4.5);
        assert_eq!(default_value(names::ENTITY_INTERACTION_RANGE), 3.0);
        assert_eq!(default_value("minecraft:nope"), 0.0);
        let attack_damage = definition(names::ATTACK_DAMAGE).unwrap();
        assert!(!attack_damage.syncable);
        assert_eq!(attack_damage.default, 2.0);
        assert!(!player_supplier().is_empty());
    }
}
