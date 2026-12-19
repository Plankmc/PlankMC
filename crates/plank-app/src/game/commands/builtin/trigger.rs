//! `/trigger <objective> [add|set <value>]` (level 0; vanilla `TriggerCommand`).
//!
//! Only a player may trigger, only `trigger` objectives, and only ones they enabled with
//! `/scoreboard players enable`. The objective's score is set (or added to; the plain form
//! adds 1), the change is broadcast, and the objective is disabled again. The result is the
//! amount for `set`, the new score otherwise.

use plank_brigadier::arguments::integer;
use plank_brigadier::{argument, literal};
use plank_protocol::packets::play::SetScore;
use plank_protocol::types::VarInt;
use plank_types::TextComponent;

use crate::game::commands::arguments::ObjectiveArgument;
use crate::game::commands::command_error_key_with;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};
use crate::game::scoreboard::formatted_objective_name;

/// What the command does with the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Set the score to 0 (no value argument).
    Simple,
    /// Add the value.
    Add,
    /// Set the value.
    Set,
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let value = |registry: &mut CommandRegistry, name: &'static str, mode: Mode| {
        literal(name).then(
            argument("value", integer()).runs(registry, move |context, exec| {
                let value = *context.argument::<i32>("value")?;
                run(context, exec, mode, value)
            }),
        )
    };
    let objective = argument("objective", ObjectiveArgument)
        .suggests_shared(super::admin_common::suggest_from(|data| {
            data.objectives.clone()
        }))
        .runs(registry, |context, exec| {
            run(context, exec, Mode::Simple, 0)
        })
        .then(value(registry, "add", Mode::Add))
        .then(value(registry, "set", Mode::Set));
    registry.register(literal("trigger").then(objective));
}

fn run(context: &Context, exec: &mut Exec<'_>, mode: Mode, value: i32) -> CommandOutcome {
    let Some(_connection) = exec.source().entity else {
        return Err(command_error_key_with(
            "permissions.requires.player",
            Vec::new(),
        ));
    };
    let name = exec.source().text_name.clone();
    let objective = context.argument::<String>("objective")?.clone();
    let Some(entry) = exec.state().scoreboard.board.objective(&objective) else {
        return Err(command_error_key_with(
            "commands.trigger.failed.invalid",
            vec![TextComponent::text(objective).into()],
        ));
    };
    if entry.criteria != "trigger" {
        return Err(command_error_key_with(
            "commands.trigger.failed.invalid",
            vec![TextComponent::text(objective).into()],
        ));
    }
    let formatted = formatted_objective_name(entry);
    let enabled = exec
        .state()
        .scoreboard
        .enabled_triggers
        .remove(&(name.clone(), objective.clone()));
    if !enabled {
        return Err(command_error_key_with(
            "commands.trigger.failed.unprimed",
            Vec::new(),
        ));
    }
    let Some(score) = exec
        .state()
        .scoreboard_change()
        .score_mut(&objective, &name)
    else {
        return Err(command_error_key_with(
            "commands.trigger.failed.unprimed",
            Vec::new(),
        ));
    };
    match mode {
        // The plain form adds 1; `add` adds the value; `set` takes it.
        Mode::Simple => score.value = score.value.wrapping_add(1),
        Mode::Add => score.value = score.value.wrapping_add(value),
        Mode::Set => score.value = value,
    }
    let current = score.value;
    exec.state().broadcast_scoreboard(&SetScore {
        owner: name.clone(),
        objective: objective.clone(),
        value: VarInt(current),
        display_name: None,
        number_format: None,
    });
    let message = match mode {
        Mode::Simple => TextComponent::translatable_with(
            "commands.trigger.simple.success",
            vec![formatted.into()],
        ),
        Mode::Add => TextComponent::translatable_with(
            "commands.trigger.add.success",
            vec![formatted.into(), value.into()],
        ),
        Mode::Set => TextComponent::translatable_with(
            "commands.trigger.set.success",
            vec![formatted.into(), value.into()],
        ),
    };
    exec.success(message, true);
    // `set` returns the amount; `add` and the plain form return the new score.
    let result = match mode {
        Mode::Set => value,
        Mode::Simple | Mode::Add => current,
    };
    Ok(result.into())
}

#[cfg(test)]
mod tests {
    use super::super::setblock::test_support::{Server, server};

    /// The returns are the score values: the amount for `set`, the new score for
    /// `add` and for the plain form (which adds 1) — in both versions.
    #[test]
    fn trigger_returns_the_score() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                let stored = |server: &Server, holder: &str| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score("trig", holder)
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add trig trigger");
                server.run("scoreboard players set Alex trig 10");
                server.run("scoreboard players enable Alex trig");
                server.run("execute store result score #res trig run trigger trig set 42");
                assert_eq!(stored(&server, "Alex"), Some(42), "{version}");
                assert_eq!(stored(&server, "#res"), Some(42), "{version}");
                server.run("scoreboard players enable Alex trig");
                server.run("execute store result score #res trig run trigger trig add 8");
                assert_eq!(stored(&server, "Alex"), Some(50), "{version}");
                assert_eq!(stored(&server, "#res"), Some(50), "{version}");
                server.run("scoreboard players enable Alex trig");
                server.run("execute store result score #res trig run trigger trig");
                assert_eq!(stored(&server, "Alex"), Some(51), "{version}");
                assert_eq!(stored(&server, "#res"), Some(51), "{version}");
            });
        }
    }
}
