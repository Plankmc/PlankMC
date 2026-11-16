//! `/help [<command>]` (level 0; vanilla `HelpCommand`).
//!
//! * `help`: one `/<usage>` line per root command the source can use (Brigadier's smart
//!   usage), sent to the source only; the result is the number of lines.
//! * `help <command: greedy string>`: parses the text as the source; if nothing parsed,
//!   `commands.help.failed`; otherwise the smart usage of the last parsed node, each line
//!   prefixed with `/<command> `.

use plank_brigadier::arguments::{get_string, greedy_string};
use plank_brigadier::{argument, literal};
use plank_types::TextComponent;

use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, CommandResult, Exec, command_error_key,
};

pub(super) fn register(registry: &mut CommandRegistry) {
    let usage = argument("command", greedy_string()).runs(registry, |context, exec| {
        let command = get_string(context, "command")?;
        help_for(exec, &command)
    });
    let node = literal("help")
        .runs(registry, |_, exec| Ok(help_all(exec)))
        .then(usage);
    registry.register(node);
}

fn help_all(exec: &mut Exec<'_>) -> CommandResult {
    let source = exec.source().clone();
    let dispatcher = exec.registry().dispatcher();
    let lines: Vec<String> = dispatcher
        .smart_usage(dispatcher.root(), &source)
        .into_iter()
        .map(|(_, usage)| format!("/{usage}"))
        .collect();
    send_lines(exec, lines)
}

fn help_for(exec: &mut Exec<'_>, command: &str) -> CommandOutcome {
    let source = exec.source().clone();
    let dispatcher = exec.registry().dispatcher();
    let parse = dispatcher.parse(command, source.clone());
    let Some(last) = parse.context().nodes().last() else {
        return Err(command_error_key("commands.help.failed", vec![]));
    };
    let input = parse.reader().string();
    let lines: Vec<String> = dispatcher
        .smart_usage(last.node(), &source)
        .into_iter()
        .map(|(_, usage)| format!("/{input} {usage}"))
        .collect();
    Ok(send_lines(exec, lines))
}

fn send_lines(exec: &mut Exec<'_>, lines: Vec<String>) -> CommandResult {
    let count = i32::try_from(lines.len()).unwrap_or(i32::MAX);
    for line in lines {
        exec.success(TextComponent::text(line), false);
    }
    count.into()
}
