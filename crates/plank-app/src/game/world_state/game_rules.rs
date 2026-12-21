//! The typed game rules of the running world (vanilla `GameRules` / `GameRuleMap`).
//!
//! The model holds every rule of the `minecraft:game_rule` registry that is available
//! without experimental features (vanilla removes the others from the world's map), in
//! registry order, starting from the stored values (`game_rules` saved data) and the table's
//! defaults. Stored keys the registry does not know never reach the model; storage keeps
//! them in the document, so they survive saves.
//!
//! Most rules are stored and reported but have no effect yet (M6 D17); the ones the game
//! reads are listed in `docs/known-differences.md`.

use std::fmt;

use plank_data::game_rules::{GAME_RULES, GameRule, GameRuleValue};
use plank_ports::GameRuleSetting;

/// A rule's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RuleValue {
    /// A boolean rule's value.
    Bool(bool),
    /// An integer rule's value.
    Int(i32),
}

impl RuleValue {
    /// The value as vanilla serializes it (`GameRule.serialize`): `true`/`false` or the
    /// decimal number. This is the text of `commands.gamerule.query` / `.set`.
    pub fn serialize(self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Int(value) => value.to_string(),
        }
    }

    /// The command result (`GameRule.getCommandResult`): 1/0 for booleans, the value for
    /// integers.
    pub fn command_result(self) -> i32 {
        match self {
            Self::Bool(value) => i32::from(value),
            Self::Int(value) => value,
        }
    }

    fn default_of(rule: &GameRule) -> Self {
        match rule.value {
            GameRuleValue::Bool(value) => Self::Bool(value),
            GameRuleValue::Int { default, .. } => Self::Int(default),
        }
    }

    /// Whether the value has the rule's type and is within its bounds.
    fn fits(self, rule: &GameRule) -> bool {
        match (self, rule.value) {
            (Self::Bool(_), GameRuleValue::Bool(_)) => true,
            (Self::Int(value), GameRuleValue::Int { min, max, .. }) => (min..=max).contains(&value),
            _ => false,
        }
    }
}

impl fmt::Display for RuleValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

/// Why a rule could not be read or set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GameRuleError {
    /// No available rule has that name.
    UnknownRule(String),
    /// The value has the other type (a boolean for an integer rule or the reverse).
    WrongType {
        /// The rule's registry path.
        rule: &'static str,
    },
    /// An integer outside the rule's bounds.
    OutOfRange {
        /// The rule's registry path.
        rule: &'static str,
        /// Smallest accepted value.
        min: i32,
        /// Largest accepted value.
        max: i32,
        /// The rejected value.
        found: i32,
    },
    /// The rule already has the value (`commands.gamerule.not_set`, arguments: the rule id
    /// and the serialized value).
    NotSet {
        /// The rule's registry path.
        rule: &'static str,
        /// The value it already has.
        value: RuleValue,
    },
}

/// Why a value text did not parse for a rule, with vanilla's (Brigadier's) translation key
/// and arguments: `BoolArgumentType.bool()` for boolean rules, `IntegerArgumentType.integer(min,
/// max)` for integer rules, and the whole text must be consumed (`GameRule.deserialize`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleValueError {
    /// The translation key, e.g. `parsing.bool.invalid`.
    pub key: &'static str,
    /// The translation arguments.
    pub args: Vec<String>,
}

/// Parses a value text for `rule` like the rule's command argument.
pub(crate) fn parse_value(rule: &GameRule, input: &str) -> Result<RuleValue, RuleValueError> {
    let error = |key: &'static str, args: Vec<String>| RuleValueError { key, args };
    // Brigadier reads an unquoted string for booleans and a run of number characters for
    // integers; anything after that is trailing input.
    match rule.value {
        GameRuleValue::Bool(_) => {
            let token: &str = input
                .split(|c: char| !is_unquoted_char(c))
                .next()
                .unwrap_or_default();
            let value = match token {
                "" => return Err(error("parsing.bool.expected", Vec::new())),
                "true" => true,
                "false" => false,
                other => return Err(error("parsing.bool.invalid", vec![other.to_owned()])),
            };
            if token.len() != input.len() {
                return Err(error("command.expected.separator", Vec::new()));
            }
            Ok(RuleValue::Bool(value))
        }
        GameRuleValue::Int { min, max, .. } => {
            let token: &str = input
                .split(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.'))
                .next()
                .unwrap_or_default();
            if token.is_empty() {
                return Err(error("parsing.int.expected", Vec::new()));
            }
            let value: i32 = token
                .parse()
                .map_err(|_| error("parsing.int.invalid", vec![token.to_owned()]))?;
            if value < min {
                return Err(error(
                    "argument.integer.low",
                    vec![min.to_string(), value.to_string()],
                ));
            }
            if value > max {
                return Err(error(
                    "argument.integer.big",
                    vec![max.to_string(), value.to_string()],
                ));
            }
            if token.len() != input.len() {
                return Err(error("command.expected.separator", Vec::new()));
            }
            Ok(RuleValue::Int(value))
        }
    }
}

/// Brigadier's `StringReader.isAllowedInUnquotedString`.
fn is_unquoted_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+')
}

/// The rule named `name` (`minecraft:` optional) if it is available without experiments.
pub(crate) fn available_rule(name: &str) -> Option<&'static GameRule> {
    plank_data::game_rules::by_name(name).filter(|rule| rule.is_enabled_by_default())
}

/// The game rules of the world.
#[derive(Debug, Clone)]
pub(crate) struct GameRules {
    /// Every available rule with its value, in registry order.
    values: Vec<(&'static GameRule, RuleValue)>,
    /// Bumped by every successful [`GameRules::set`]: the version of the values, so a
    /// snapshot taken from them knows when it went stale. Cache metadata only: equality
    /// compares the values.
    version: u64,
}

impl PartialEq for GameRules {
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values
    }
}

impl Eq for GameRules {}

impl Default for GameRules {
    fn default() -> Self {
        Self::from_stored(&[])
    }
}

impl GameRules {
    /// The rules from stored values (keys are registry paths, with or without `minecraft:`);
    /// a rule without a stored value, or whose stored value has the wrong type or is out of
    /// bounds, starts at its default.
    pub fn from_stored(stored: &[(String, GameRuleSetting)]) -> Self {
        let values = GAME_RULES
            .iter()
            .filter(|rule| rule.is_enabled_by_default())
            .map(|rule| {
                let stored = stored
                    .iter()
                    .find(|(name, _)| name.strip_prefix("minecraft:").unwrap_or(name) == rule.name)
                    .map(|(_, value)| match *value {
                        GameRuleSetting::Bool(value) => RuleValue::Bool(value),
                        GameRuleSetting::Int(value) => RuleValue::Int(value),
                    })
                    .filter(|value| value.fits(rule));
                (rule, stored.unwrap_or_else(|| RuleValue::default_of(rule)))
            })
            .collect();
        Self { values, version: 0 }
    }

    /// The version of the values: bumped by every successful [`GameRules::set`], so a
    /// snapshot built from the values can tell whether it is still fresh.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Every available rule with its value, in registry order (the order of the
    /// `/gamerule` literals).
    pub fn iter(&self) -> impl Iterator<Item = (&'static GameRule, RuleValue)> + '_ {
        self.values.iter().map(|(rule, value)| (*rule, *value))
    }

    /// The value of the rule `name` (`minecraft:` optional).
    pub fn get(&self, name: &str) -> Option<RuleValue> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        self.values
            .iter()
            .find(|(rule, _)| rule.name == path)
            .map(|(_, value)| *value)
    }

    /// The value of the boolean rule `name`; `false` for an unknown or integer rule.
    pub fn get_bool(&self, name: &str) -> bool {
        matches!(self.get(name), Some(RuleValue::Bool(true)))
    }

    /// The value of the integer rule `name`.
    pub fn get_int(&self, name: &str) -> Option<i32> {
        match self.get(name)? {
            RuleValue::Int(value) => Some(value),
            RuleValue::Bool(_) => None,
        }
    }

    /// Sets a rule (`/gamerule <rule> <value>`): unknown rules, values of the wrong type or
    /// out of bounds, and unchanged values ([`GameRuleError::NotSet`]) are refused. Returns
    /// the rule; the caller applies the rule's side effects (`onGameRuleChanged`).
    pub fn set(
        &mut self,
        name: &str,
        value: RuleValue,
    ) -> Result<&'static GameRule, GameRuleError> {
        self.write(name, value, false)
    }

    /// Sets a rule from the game rules screen (`ServerboundSetGameRulePacket`): like
    /// [`Self::set`] but an unchanged value is written (and its side effects run) again.
    pub fn force_set(
        &mut self,
        name: &str,
        value: RuleValue,
    ) -> Result<&'static GameRule, GameRuleError> {
        self.write(name, value, true)
    }

    fn write(
        &mut self,
        name: &str,
        value: RuleValue,
        keep_unchanged: bool,
    ) -> Result<&'static GameRule, GameRuleError> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        let Some((rule, current)) = self.values.iter_mut().find(|(rule, _)| rule.name == path)
        else {
            return Err(GameRuleError::UnknownRule(name.to_owned()));
        };
        let rule: &'static GameRule = rule;
        match (value, rule.value) {
            (RuleValue::Int(found), GameRuleValue::Int { min, max, .. })
                if !(min..=max).contains(&found) =>
            {
                return Err(GameRuleError::OutOfRange {
                    rule: rule.name,
                    min,
                    max,
                    found,
                });
            }
            _ if !value.fits(rule) => return Err(GameRuleError::WrongType { rule: rule.name }),
            _ => {}
        }
        if *current == value && !keep_unchanged {
            return Err(GameRuleError::NotSet {
                rule: rule.name,
                value,
            });
        }
        *current = value;
        self.version = self.version.wrapping_add(1);
        Ok(rule)
    }

    /// Every rule with its value for the level save, keyed by registry path.
    pub fn to_stored(&self) -> Vec<(String, GameRuleSetting)> {
        self.values
            .iter()
            .map(|(rule, value)| {
                let setting = match *value {
                    RuleValue::Bool(value) => GameRuleSetting::Bool(value),
                    RuleValue::Int(value) => GameRuleSetting::Int(value),
                };
                (rule.name.to_owned(), setting)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> &'static GameRule {
        plank_data::game_rules::by_name(name).unwrap()
    }

    #[test]
    fn defaults_cover_every_available_rule_in_registry_order() {
        let rules = GameRules::default();
        let names: Vec<&str> = rules.iter().map(|(rule, _)| rule.name).collect();
        let expected: Vec<&str> = GAME_RULES
            .iter()
            .filter(|rule| rule.is_enabled_by_default())
            .map(|rule| rule.name)
            .collect();
        assert_eq!(names, expected);
        assert!(rules.get_bool("send_command_feedback"));
        assert!(rules.get_bool("minecraft:log_admin_commands"));
        assert!(!rules.get_bool("reduced_debug_info"));
        assert_eq!(rules.get_int("random_tick_speed"), Some(3));
        assert_eq!(rules.get("max_minecart_speed"), None, "experimental");
        assert_eq!(rules.get("doDaylightCycle"), None);
        assert!(!rules.get_bool("random_tick_speed"));
    }

    #[test]
    fn stored_values_load_and_bad_ones_fall_back_to_defaults() {
        let rules = GameRules::from_stored(&[
            ("advance_time".to_owned(), GameRuleSetting::Bool(false)),
            ("minecraft:pvp".to_owned(), GameRuleSetting::Bool(false)),
            ("random_tick_speed".to_owned(), GameRuleSetting::Int(100)),
            // Wrong type and out of bounds: defaults.
            ("keep_inventory".to_owned(), GameRuleSetting::Int(1)),
            ("max_entity_cramming".to_owned(), GameRuleSetting::Int(-5)),
            ("example:custom".to_owned(), GameRuleSetting::Int(1)),
        ]);
        assert!(!rules.get_bool("advance_time"));
        assert!(!rules.get_bool("pvp"));
        assert_eq!(rules.get_int("random_tick_speed"), Some(100));
        assert!(!rules.get_bool("keep_inventory"));
        assert_eq!(rules.get_int("max_entity_cramming"), Some(24));
    }

    #[test]
    fn set_validates_like_the_command() {
        let mut rules = GameRules::default();
        assert_eq!(
            rules
                .set("keep_inventory", RuleValue::Bool(true))
                .unwrap()
                .name,
            "keep_inventory"
        );
        assert!(rules.get_bool("keep_inventory"));
        assert_eq!(
            rules.set("minecraft:keep_inventory", RuleValue::Bool(true)),
            Err(GameRuleError::NotSet {
                rule: "keep_inventory",
                value: RuleValue::Bool(true)
            })
        );
        assert_eq!(
            rules.set("keep_inventory", RuleValue::Int(1)),
            Err(GameRuleError::WrongType {
                rule: "keep_inventory"
            })
        );
        assert_eq!(
            rules.set("random_tick_speed", RuleValue::Int(-1)),
            Err(GameRuleError::OutOfRange {
                rule: "random_tick_speed",
                min: 0,
                max: i32::MAX,
                found: -1
            })
        );
        assert_eq!(
            rules.set("nope", RuleValue::Bool(true)),
            Err(GameRuleError::UnknownRule("nope".to_owned()))
        );
        assert!(matches!(
            rules.set("max_minecart_speed", RuleValue::Int(8)),
            Err(GameRuleError::UnknownRule(_))
        ));
    }

    #[test]
    fn stored_round_trip_keeps_every_value() {
        let mut rules = GameRules::default();
        rules.set("respawn_radius", RuleValue::Int(0)).unwrap();
        rules.set("mob_griefing", RuleValue::Bool(false)).unwrap();
        let stored = rules.to_stored();
        assert_eq!(stored.len(), rules.iter().count());
        assert_eq!(GameRules::from_stored(&stored), rules);
    }

    #[test]
    fn values_serialize_and_give_command_results() {
        assert_eq!(RuleValue::Bool(true).serialize(), "true");
        assert_eq!(RuleValue::Int(-3).serialize(), "-3");
        assert_eq!(RuleValue::Bool(false).command_result(), 0);
        assert_eq!(RuleValue::Bool(true).command_result(), 1);
        assert_eq!(RuleValue::Int(42).command_result(), 42);
    }

    #[test]
    fn parse_follows_brigadier() {
        let bool_rule = rule("pvp");
        let int_rule = rule("random_tick_speed");
        assert_eq!(parse_value(bool_rule, "true"), Ok(RuleValue::Bool(true)));
        assert_eq!(parse_value(bool_rule, "false"), Ok(RuleValue::Bool(false)));
        let err = parse_value(bool_rule, "yes").unwrap_err();
        assert_eq!(
            (err.key, err.args),
            ("parsing.bool.invalid", vec!["yes".to_owned()])
        );
        assert_eq!(
            parse_value(bool_rule, "").unwrap_err().key,
            "parsing.bool.expected"
        );
        assert_eq!(
            parse_value(bool_rule, "true!").unwrap_err().key,
            "command.expected.separator"
        );
        assert_eq!(parse_value(int_rule, "10"), Ok(RuleValue::Int(10)));
        let low = parse_value(int_rule, "-1").unwrap_err();
        assert_eq!(
            (low.key, low.args),
            (
                "argument.integer.low",
                vec!["0".to_owned(), "-1".to_owned()]
            )
        );
        assert_eq!(
            parse_value(int_rule, "1.5").unwrap_err().key,
            "parsing.int.invalid"
        );
        assert_eq!(
            parse_value(int_rule, "x").unwrap_err().key,
            "parsing.int.expected"
        );
        assert_eq!(
            parse_value(int_rule, "99999999999").unwrap_err().key,
            "parsing.int.invalid"
        );
        let capped = rule("players_sleeping_percentage");
        assert!(parse_value(capped, "50").is_ok());
        assert!(available_rule("minecraft:pvp").is_some());
        assert!(available_rule("max_minecart_speed").is_none());
    }
}
