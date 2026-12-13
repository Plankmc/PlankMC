//! `/trigger <objective> [add|set <value>]` (level 0; vanilla `TriggerCommand`).
//!
//! Only a player may trigger, only `trigger` objectives, and only ones they enabled with
//! `/scoreboard players enable`. The objective's score is set (or added to), the change is
//! broadcast, and the objective is disabled again.

use plank_brigadier::arguments::integer;
use plank_brigadier::{argument, literal};
use plank_protocol::packets::play::SetScore;
use plank_protocol::types::VarInt;
use plank_types::TextComponent;

use crate::game::commands::arguments::ObjectiveArgument;
use crate::game::commands::command_error_key_with;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};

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
        Mode::Simple | Mode::Set => score.value = value,
        Mode::Add => score.value = score.value.saturating_add(value),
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
        Mode::Simple => TextComponent::translatable(
            "commands.trigger.simple.success",
            vec![TextComponent::text(objective)],
        ),
        Mode::Add => TextComponent::translatable_with(
            "commands.trigger.add.success",
            vec![TextComponent::text(objective).into(), value.into()],
        ),
        Mode::Set => TextComponent::translatable_with(
            "commands.trigger.set.success",
            vec![TextComponent::text(objective).into(), value.into()],
        ),
    };
    exec.success(message, true);
    Ok(1.into())
}
