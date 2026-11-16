//! Game rules: names, value types, defaults and bounds of vanilla 26.3's rules.
//!
//! The table is transcribed by hand as facts from vanilla's game rule registrations (names,
//! categories, defaults, integer bounds, required feature flags). Its order is the network
//! order of the `minecraft:game_rule` registry (`data/26.3/registries.json`); a test checks
//! the two agree, so a version bump that adds, removes or reorders rules fails until the table
//! is updated.

/// The category a rule is listed under (vanilla's `GameRuleCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameRuleCategory {
    /// `minecraft:player`.
    Player,
    /// `minecraft:mobs`.
    Mobs,
    /// `minecraft:spawning`.
    Spawning,
    /// `minecraft:drops`.
    Drops,
    /// `minecraft:updates`.
    Updates,
    /// `minecraft:chat`.
    Chat,
    /// `minecraft:misc`.
    Misc,
}

/// The value type of a rule with its default (and bounds for integers, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameRuleValue {
    /// A boolean rule.
    Bool(bool),
    /// An integer rule; values outside `min..=max` are rejected.
    Int {
        /// Default value.
        default: i32,
        /// Smallest accepted value.
        min: i32,
        /// Largest accepted value (`i32::MAX` when unbounded).
        max: i32,
    },
}

/// One game rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GameRule {
    /// Registry path, e.g. `advance_time` (the identifier is `minecraft:<name>`).
    pub name: &'static str,
    /// Category.
    pub category: GameRuleCategory,
    /// Type, default and bounds.
    pub value: GameRuleValue,
    /// The feature flag the rule requires, if any. A rule whose flag is not enabled is not
    /// available (vanilla removes it from the world's rules).
    pub required_feature: Option<&'static str>,
}

impl GameRule {
    /// The rule's network id (its index in the `minecraft:game_rule` registry).
    pub fn network_id(&self) -> u32 {
        GAME_RULES
            .iter()
            .position(|rule| rule.name == self.name)
            .and_then(|index| u32::try_from(index).ok())
            .unwrap_or(u32::MAX)
    }

    /// Whether the rule is available without experimental features.
    pub fn is_enabled_by_default(&self) -> bool {
        self.required_feature.is_none()
    }

    /// The default value as vanilla serializes it (`true`/`false` or the number).
    pub fn default_string(&self) -> String {
        match self.value {
            GameRuleValue::Bool(value) => value.to_string(),
            GameRuleValue::Int { default, .. } => default.to_string(),
        }
    }
}

const fn rule(
    name: &'static str,
    category: GameRuleCategory,
    value: GameRuleValue,
    required_feature: Option<&'static str>,
) -> GameRule {
    GameRule {
        name,
        category,
        value,
        required_feature,
    }
}

/// Every game rule in network id order.
pub static GAME_RULES: &[GameRule] = &[
    rule(
        "advance_time",
        GameRuleCategory::Updates,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "advance_weather",
        GameRuleCategory::Updates,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "allow_entering_nether_using_portals",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "block_drops",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "block_explosion_drop_decay",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "command_blocks_work",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "command_block_output",
        GameRuleCategory::Chat,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "drowning_damage",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "elytra_movement_check",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "ender_pearls_vanish_on_death",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "entity_drops",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "fall_damage",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "fire_damage",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "fire_spread_radius_around_player",
        GameRuleCategory::Updates,
        GameRuleValue::Int {
            default: 128,
            min: -1,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "forgive_dead_players",
        GameRuleCategory::Mobs,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "freeze_damage",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "global_sound_events",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "immediate_respawn",
        GameRuleCategory::Player,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "keep_inventory",
        GameRuleCategory::Player,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "lava_source_conversion",
        GameRuleCategory::Updates,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "limited_crafting",
        GameRuleCategory::Player,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "locator_bar",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "log_admin_commands",
        GameRuleCategory::Chat,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "max_block_modifications",
        GameRuleCategory::Misc,
        GameRuleValue::Int {
            default: 32768,
            min: 1,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "max_command_forks",
        GameRuleCategory::Misc,
        GameRuleValue::Int {
            default: 65536,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "max_command_sequence_length",
        GameRuleCategory::Misc,
        GameRuleValue::Int {
            default: 65536,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "max_entity_cramming",
        GameRuleCategory::Mobs,
        GameRuleValue::Int {
            default: 24,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "max_minecart_speed",
        GameRuleCategory::Misc,
        GameRuleValue::Int {
            default: 8,
            min: 1,
            max: 1000,
        },
        Some("minecraft:minecart_improvements"),
    ),
    rule(
        "max_snow_accumulation_height",
        GameRuleCategory::Updates,
        GameRuleValue::Int {
            default: 1,
            min: 0,
            max: 8,
        },
        None,
    ),
    rule(
        "mob_drops",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "mob_explosion_drop_decay",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "mob_griefing",
        GameRuleCategory::Mobs,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "natural_health_regeneration",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "player_movement_check",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "players_nether_portal_creative_delay",
        GameRuleCategory::Player,
        GameRuleValue::Int {
            default: 0,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "players_nether_portal_default_delay",
        GameRuleCategory::Player,
        GameRuleValue::Int {
            default: 80,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "players_sleeping_percentage",
        GameRuleCategory::Player,
        GameRuleValue::Int {
            default: 100,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "projectiles_can_break_blocks",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "pvp",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "raids",
        GameRuleCategory::Mobs,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "random_tick_speed",
        GameRuleCategory::Updates,
        GameRuleValue::Int {
            default: 3,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "reduced_debug_info",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "respawn_radius",
        GameRuleCategory::Player,
        GameRuleValue::Int {
            default: 10,
            min: 0,
            max: i32::MAX,
        },
        None,
    ),
    rule(
        "send_command_feedback",
        GameRuleCategory::Chat,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "show_advancement_messages",
        GameRuleCategory::Chat,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "show_death_messages",
        GameRuleCategory::Chat,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawner_blocks_work",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_mobs",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_monsters",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_patrols",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_phantoms",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_wandering_traders",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spawn_wardens",
        GameRuleCategory::Spawning,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spectators_generate_chunks",
        GameRuleCategory::Player,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "spread_vines",
        GameRuleCategory::Updates,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "tnt_explodes",
        GameRuleCategory::Misc,
        GameRuleValue::Bool(true),
        None,
    ),
    rule(
        "tnt_explosion_drop_decay",
        GameRuleCategory::Drops,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "universal_anger",
        GameRuleCategory::Mobs,
        GameRuleValue::Bool(false),
        None,
    ),
    rule(
        "water_source_conversion",
        GameRuleCategory::Updates,
        GameRuleValue::Bool(true),
        None,
    ),
];

/// The rule named `name`, with or without the `minecraft:` namespace.
pub fn by_name(name: &str) -> Option<&'static GameRule> {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    GAME_RULES.iter().find(|rule| rule.name == path)
}

/// The rule with network id `id`.
pub fn by_network_id(id: u32) -> Option<&'static GameRule> {
    GAME_RULES.get(usize::try_from(id).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_matches_the_registry() {
        let registry = crate::registry::static_registry("minecraft:game_rule").unwrap();
        let names: Vec<String> = GAME_RULES
            .iter()
            .map(|rule| format!("minecraft:{}", rule.name))
            .collect();
        assert_eq!(names, registry.entries);
    }

    #[test]
    fn lookups_and_defaults() {
        let rule = by_name("minecraft:random_tick_speed").unwrap();
        assert_eq!(
            rule.value,
            GameRuleValue::Int {
                default: 3,
                min: 0,
                max: i32::MAX
            }
        );
        assert_eq!(
            by_name("send_command_feedback").unwrap().default_string(),
            "true"
        );
        assert_eq!(
            by_name("keep_inventory").unwrap().value,
            GameRuleValue::Bool(false)
        );
        assert_eq!(by_network_id(0).unwrap().name, "advance_time");
        assert_eq!(
            by_name("log_admin_commands").unwrap().category,
            GameRuleCategory::Chat
        );
        assert!(
            !by_name("max_minecart_speed")
                .unwrap()
                .is_enabled_by_default()
        );
        assert_eq!(
            GAME_RULES
                .iter()
                .filter(|r| r.is_enabled_by_default())
                .count(),
            58
        );
        for (index, rule) in GAME_RULES.iter().enumerate() {
            assert_eq!(rule.network_id() as usize, index);
            if let GameRuleValue::Int { default, min, max } = rule.value {
                assert!((min..=max).contains(&default), "{}", rule.name);
            }
        }
        assert!(by_name("doDaylightCycle").is_none());
    }
}
