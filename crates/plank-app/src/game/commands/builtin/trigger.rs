//! `/trigger <objective> [add|set <value>]` (level 0; vanilla `TriggerCommand`).
//!
//! Only a player may trigger, only `trigger` objectives whose score `/scoreboard players
//! enable` unlocked for them. The simple form adds 1, `add` adds the value and `set` sets
//! it; the score locks again, the change is broadcast, and the result is the new score
//! (`set` returns its value).

use plank_brigadier::arguments::integer;
use plank_brigadier::{argument, literal};
use plank_protocol::packets::play::SetScore;
use plank_protocol::types::VarInt;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::ObjectiveArgument;
use crate::game::commands::command_error_key_with;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};
use crate::game::scoreboard::{formatted_objective_name, packet_format};

/// What the command does with the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Add 1 (no value argument).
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
    let objective = context.argument::<String>("objective")?.clone();
    let name = exec.source().text_name.clone();
    let formatted = {
        let board = &exec.state().scoreboard.board;
        let Some(entry) = board.objective(&objective) else {
            return Err(command_error_key_with(
                "arguments.objective.notFound",
                vec![TranslationArg::Component(TextComponent::text(
                    objective.clone(),
                ))],
            ));
        };
        if entry.criteria != "trigger" {
            return Err(command_error_key_with(
                "commands.trigger.failed.invalid",
                Vec::new(),
            ));
        }
        // Ready only with an existing, unlocked score.
        if board.score(&objective, &name).is_none_or(|s| s.locked) {
            return Err(command_error_key_with(
                "commands.trigger.failed.unprimed",
                Vec::new(),
            ));
        }
        formatted_objective_name(entry)
    };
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
    score.locked = true;
    let current = match mode {
        Mode::Simple => {
            score.value = score.value.wrapping_add(1);
            score.value
        }
        Mode::Add => {
            score.value = score.value.wrapping_add(value);
            score.value
        }
        Mode::Set => {
            score.value = value;
            value
        }
    };
    let display_name = score.display_name.clone();
    let number_format = score.number_format.as_ref().map(packet_format);
    exec.state().broadcast_scoreboard(&SetScore {
        owner: name.clone(),
        objective: objective.clone(),
        value: VarInt(current),
        display_name,
        number_format,
    });
    let message = match mode {
        Mode::Simple => {
            TextComponent::translatable("commands.trigger.simple.success", vec![formatted])
        }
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
    Ok(current.into())
}
