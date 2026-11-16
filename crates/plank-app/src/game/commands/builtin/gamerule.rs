//! `/gamerule <rule> [<value>]` (level 2; vanilla `GameRuleCommand`).
//!
//! Every game rule available without experimental features gets two literals, its id
//! (`keep_inventory`) and its full identifier (`minecraft:keep_inventory`), each with a
//! `value` argument of the rule's type (`brigadier:bool`, or `brigadier:integer` with the
//! rule's bounds).
//!
//! * `gamerule <rule>`: `commands.gamerule.query` (id, serialized value) to the source only.
//! * `gamerule <rule> <value>`: the same value fails with `commands.gamerule.not_set` (id,
//!   value); otherwise the rule is set with vanilla's side effects (see
//!   `ServerState::set_game_rule`) and `commands.gamerule.set` (id, value) is broadcast.
//!
//! Both return the rule's command result (booleans 1/0, integers the value).
//!
//! Vanilla visits the rules in the iteration order of an identity hash map, so its literal
//! order changes from run to run; Plank uses registry order (each id followed by its
//! `minecraft:` form, as vanilla pairs them).

use plank_brigadier::arguments::{bool_arg, get_bool, get_integer, integer_range};
use plank_brigadier::{Requirement, argument, literal};
use plank_data::game_rules::{GAME_RULES, GameRule, GameRuleValue};
use plank_types::TextComponent;

use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, CommandResult, Context, Exec,
    command_error, command_error_key,
};
use crate::game::world_state::game_rules::{GameRuleError, RuleValue};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let mut node = literal("gamerule").requires(Requirement::Level(LEVEL));
    for rule in GAME_RULES
        .iter()
        .filter(|rule| rule.is_enabled_by_default())
    {
        let unqualified = rule_arguments(registry, rule, literal(rule.name));
        let qualified = rule_arguments(registry, rule, literal(format!("minecraft:{}", rule.name)));
        node = node.then(unqualified).then(qualified);
    }
    registry.register(node);
}

/// `buildRuleArguments`: the literal queries, its `value` child sets.
fn rule_arguments(
    registry: &mut CommandRegistry,
    rule: &'static GameRule,
    literal: Builder,
) -> Builder {
    let value = match rule.value {
        GameRuleValue::Bool(_) => argument("value", bool_arg()),
        GameRuleValue::Int { min, max, .. } => argument("value", integer_range(min, max)),
    }
    .runs(registry, move |context, exec| set(context, exec, rule));
    literal
        .runs(registry, move |_, exec| Ok(query(exec, rule)))
        .then(value)
}

fn query(exec: &mut Exec<'_>, rule: &'static GameRule) -> CommandResult {
    let value = exec
        .state()
        .game_rules()
        .get(rule.name)
        .unwrap_or_else(|| default_value(rule));
    exec.success(
        TextComponent::translatable(
            "commands.gamerule.query",
            vec![
                TextComponent::text(rule.name),
                TextComponent::text(value.serialize()),
            ],
        ),
        false,
    );
    value.command_result().into()
}

fn set(context: &Context, exec: &mut Exec<'_>, rule: &'static GameRule) -> CommandOutcome {
    let value = match rule.value {
        GameRuleValue::Bool(_) => RuleValue::Bool(get_bool(context, "value")?),
        GameRuleValue::Int { .. } => RuleValue::Int(get_integer(context, "value")?),
    };
    let serialized = value.serialize();
    match exec.state().set_game_rule(rule.name, value) {
        Ok(_) => {}
        Err(GameRuleError::NotSet { .. }) => {
            return Err(command_error_key(
                "commands.gamerule.not_set",
                vec![
                    TextComponent::text(rule.name),
                    TextComponent::text(serialized),
                ],
            ));
        }
        // The argument type already enforces the rule's type and bounds, and every rule
        // registered here is in the world's map.
        Err(other) => {
            return Err(command_error(TextComponent::text(format!(
                "Cannot set game rule {}: {other:?}",
                rule.name
            ))));
        }
    }
    exec.success(
        TextComponent::translatable(
            "commands.gamerule.set",
            vec![
                TextComponent::text(rule.name),
                TextComponent::text(serialized),
            ],
        ),
        true,
    );
    Ok(value.command_result().into())
}

fn default_value(rule: &GameRule) -> RuleValue {
    match rule.value {
        GameRuleValue::Bool(value) => RuleValue::Bool(value),
        GameRuleValue::Int { default, .. } => RuleValue::Int(default),
    }
}
