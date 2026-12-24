//! The modifiers a player's own state puts on its attributes (M10 design D21, S19): sprinting
//! (`LivingEntity.setSprinting`) and the creative-mode interaction ranges (the player tick's
//! game-mode attribute update).

use super::definitions::names;
use super::map::AttributeMap;
use super::{AttributeModifier, Operation};

/// `LivingEntity.SPEED_MODIFIER_SPRINTING_ID`.
pub const SPRINTING_ID: &str = "minecraft:sprinting";
/// `Player.CREATIVE_BLOCK_INTERACTION_RANGE_MODIFIER_ID`.
pub const CREATIVE_BLOCK_RANGE_ID: &str = "minecraft:creative_mode_block_range";
/// `Player.CREATIVE_ENTITY_INTERACTION_RANGE_MODIFIER_ID`.
pub const CREATIVE_ENTITY_RANGE_ID: &str = "minecraft:creative_mode_entity_range";

/// The sprinting modifier: `0.3F` widened, multiplying the total (S19:
/// 0.30000001192092896 op 2).
pub fn sprinting_modifier() -> AttributeModifier {
    AttributeModifier::new(
        SPRINTING_ID,
        f64::from(0.3_f32),
        Operation::AddMultipliedTotal,
    )
}

/// `LivingEntity.setSprinting`: the modifier is removed (dirty only when it was there), then
/// added again while sprinting (dirty).
pub fn set_sprinting(map: &mut AttributeMap, sprinting: bool) {
    map.remove_modifier(names::MOVEMENT_SPEED, SPRINTING_ID);
    if sprinting {
        map.add_modifier(names::MOVEMENT_SPEED, sprinting_modifier(), false);
    }
}

/// Whether the sprinting modifier is on movement speed.
pub fn is_sprinting(map: &AttributeMap) -> bool {
    map.has_modifier(names::MOVEMENT_SPEED, SPRINTING_ID)
}

/// The game-mode part of the player tick: creative players carry +0.5 block and +2.0 entity
/// interaction range (`add_value`), everyone else neither. The instances are created even when
/// nothing changes, which is what makes a fresh player's first sync list both ranges.
pub fn update_game_mode_modifiers(map: &mut AttributeMap, creative: bool) {
    if creative {
        map.add_modifier(
            names::BLOCK_INTERACTION_RANGE,
            AttributeModifier::new(CREATIVE_BLOCK_RANGE_ID, 0.5, Operation::AddValue),
            false,
        );
        map.add_modifier(
            names::ENTITY_INTERACTION_RANGE,
            AttributeModifier::new(CREATIVE_ENTITY_RANGE_ID, 2.0, Operation::AddValue),
            false,
        );
    } else {
        map.remove_modifier(names::BLOCK_INTERACTION_RANGE, CREATIVE_BLOCK_RANGE_ID);
        map.remove_modifier(names::ENTITY_INTERACTION_RANGE, CREATIVE_ENTITY_RANGE_ID);
    }
}

/// What a player's entity tick does to its attributes: the game-mode modifiers and the
/// living base tick's frost check, which looks movement speed up (creating its instance).
/// PL (W2) adds the powder-snow slowdown to that check.
pub fn player_tick(map: &mut AttributeMap, creative: bool) {
    map.touch(names::MOVEMENT_SPEED);
    update_game_mode_modifiers(map, creative);
    // `updatePlayerAttributes` looks the waypoint range up (for its crouch modifier), so
    // every ticked player has the instance.
    map.touch(names::WAYPOINT_TRANSMIT_RANGE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creative_range_modifiers() {
        let mut map = AttributeMap::for_player();
        player_tick(&mut map, false);
        // A fresh survival player's first tick creates both ranges and movement speed.
        assert_eq!(
            map.take_dirty(),
            [
                "minecraft:block_interaction_range",
                "minecraft:entity_interaction_range",
                "minecraft:movement_speed"
            ]
        );
        player_tick(&mut map, true);
        assert_eq!(
            map.take_dirty(),
            [
                "minecraft:block_interaction_range",
                "minecraft:entity_interaction_range"
            ]
        );
        assert_eq!(map.value(names::BLOCK_INTERACTION_RANGE), 5.0);
        assert_eq!(map.value(names::ENTITY_INTERACTION_RANGE), 5.0);
        // Ticking on in creative changes nothing.
        player_tick(&mut map, true);
        assert!(map.take_dirty().is_empty());
        player_tick(&mut map, false);
        assert_eq!(map.take_dirty().len(), 2);
        assert_eq!(map.value(names::BLOCK_INTERACTION_RANGE), 4.5);
        assert!(
            map.instance(names::ENTITY_INTERACTION_RANGE)
                .unwrap()
                .modifiers
                .is_empty()
        );
    }

    #[test]
    fn sprint_modifier_kept() {
        let mut map = AttributeMap::for_player();
        set_sprinting(&mut map, true);
        assert!(is_sprinting(&map));
        assert_eq!(map.take_dirty(), ["minecraft:movement_speed"]);
        let speed = map.instance(names::MOVEMENT_SPEED).unwrap();
        assert_eq!(speed.base, f64::from(0.1_f32));
        assert_eq!(speed.modifiers[0].0.amount, f64::from(0.3_f32));
        assert!((map.value(names::MOVEMENT_SPEED) - 0.13).abs() < 1e-6);
        // Sprinting again re-adds the modifier: dirty again, still one modifier.
        set_sprinting(&mut map, true);
        assert_eq!(map.take_dirty(), ["minecraft:movement_speed"]);
        assert_eq!(
            map.instance(names::MOVEMENT_SPEED).unwrap().modifiers.len(),
            1
        );
        // The player tick and equipment changes keep it.
        player_tick(&mut map, false);
        assert!(is_sprinting(&map));
        set_sprinting(&mut map, false);
        assert_eq!(
            map.take_dirty(),
            [
                "minecraft:block_interaction_range",
                "minecraft:entity_interaction_range",
                "minecraft:movement_speed"
            ]
        );
        // Stopping when not sprinting changes nothing.
        set_sprinting(&mut map, false);
        assert!(map.take_dirty().is_empty());
    }
}
