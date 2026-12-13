//! The beacon block entity's effect fields, shared by the beacon menu and the beacon tick.
//!
//! This is deliberately small and free of menu or tick code: the menu (`set_beacon`) writes
//! the chosen powers through [`set_effects`] and reads the pyramid level through [`levels`]; the
//! tick that grows the beam and gives the effects owns the `Levels` field and reads the same
//! keys. The saved fields are `Levels` (int), `primary_effect` and `secondary_effect` (effect
//! ids as strings, absent when none).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// Key of the primary power.
pub const PRIMARY_EFFECT: &str = "primary_effect";
/// Key of the secondary power.
pub const SECONDARY_EFFECT: &str = "secondary_effect";
/// Key of the pyramid level.
pub const LEVELS: &str = "Levels";

/// The powers a beacon accepts, by the pyramid level that unlocks them.
pub const BEACON_EFFECTS: [&[&str]; 4] = [
    &["minecraft:speed", "minecraft:haste"],
    &["minecraft:resistance", "minecraft:jump_boost"],
    &["minecraft:strength"],
    &["minecraft:regeneration"],
];

fn registry() -> Option<&'static plank_data::registry::Registry> {
    plank_data::registry::static_registry("minecraft:mob_effect")
}

fn effect_id(name: &str) -> Option<u32> {
    registry().and_then(|registry| registry.id_of(name))
}

/// `getRequiredLevelsFor`: the level an effect needs, 0 for none and `i32::MAX` for an effect a
/// beacon never gives.
pub fn required_levels(effect: Option<u32>) -> i32 {
    let Some(effect) = effect else {
        return 0;
    };
    for (index, list) in BEACON_EFFECTS.iter().enumerate() {
        if list.iter().any(|name| effect_id(name) == Some(effect)) {
            return i32::try_from(index).unwrap_or(0) + 1;
        }
    }
    i32::MAX
}

/// `BeaconBlockEntity.validateEffects`: whether the pair is allowed at `levels`.
pub fn validate_effects(primary: Option<u32>, secondary: Option<u32>, levels: i32) -> bool {
    if secondary.is_some() && levels < 4 {
        return false;
    }
    let primary_level = required_levels(primary);
    let secondary_level = required_levels(secondary);
    if primary_level > levels || secondary_level > levels {
        return false;
    }
    if primary_level >= 4 {
        return false;
    }
    secondary_level == 0 || secondary_level >= 4 || primary == secondary
}

/// The saved pyramid level of the beacon at `pos` (0 when there is none).
pub fn levels(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    world
        .block_entity(pos)
        .and_then(|entity| entity.nbt.int(LEVELS))
        .unwrap_or(0)
}

/// The saved effect `key` of the beacon at `pos`, as a registry id.
pub fn effect(world: &dyn BlockWorld, pos: BlockPos, key: &str) -> Option<u32> {
    let name = world.block_entity(pos)?.nbt.string(key)?;
    if name.contains(':') {
        effect_id(name)
    } else {
        effect_id(&format!("minecraft:{name}"))
    }
}

/// Stores the chosen powers in the beacon at `pos` when [`validate_effects`] accepts them at its
/// saved level; returns whether they were stored. A `None` power clears its field.
pub fn set_effects(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    primary: Option<u32>,
    secondary: Option<u32>,
) -> bool {
    if !validate_effects(primary, secondary, levels(world, pos)) {
        return false;
    }
    let Some(registry) = registry() else {
        return false;
    };
    let Some(entity) = world.block_entity_mut(pos) else {
        return false;
    };
    for (key, effect) in [(PRIMARY_EFFECT, primary), (SECONDARY_EFFECT, secondary)] {
        match effect.and_then(|id| registry.entry(id)) {
            Some(name) => {
                entity.nbt.insert(key, name.to_owned());
            }
            None => {
                entity.nbt.remove(key);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> Option<u32> {
        effect_id(name)
    }

    #[test]
    fn required_levels_follow_the_tiers() {
        assert_eq!(required_levels(None), 0);
        assert_eq!(required_levels(id("minecraft:speed")), 1);
        assert_eq!(required_levels(id("minecraft:jump_boost")), 2);
        assert_eq!(required_levels(id("minecraft:strength")), 3);
        assert_eq!(required_levels(id("minecraft:regeneration")), 4);
        assert_eq!(required_levels(id("minecraft:poison")), i32::MAX);
    }

    #[test]
    fn validation_follows_the_pyramid_level() {
        let speed = id("minecraft:speed");
        let haste = id("minecraft:haste");
        let strength = id("minecraft:strength");
        let regeneration = id("minecraft:regeneration");
        assert!(validate_effects(None, None, 0));
        assert!(validate_effects(speed, None, 1));
        assert!(!validate_effects(strength, None, 2));
        assert!(validate_effects(strength, None, 3));
        // The secondary power needs level 4.
        assert!(!validate_effects(speed, speed, 3));
        assert!(validate_effects(speed, speed, 4));
        // A secondary other than the primary must be regeneration.
        assert!(validate_effects(speed, regeneration, 4));
        assert!(!validate_effects(speed, haste, 4));
        // Regeneration is only a secondary power.
        assert!(!validate_effects(regeneration, None, 4));
        assert!(!validate_effects(id("minecraft:poison"), None, 4));
    }
}
