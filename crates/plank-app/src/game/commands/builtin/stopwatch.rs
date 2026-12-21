//! `/stopwatch create|query|restart|remove` (level 2; vanilla
//! `StopwatchCommand`): the server's named stopwatches, broadcast to
//! operators on success, with the duplicate and missing failures as command
//! errors.

use plank_brigadier::arguments::{double_arg, get_double};
use plank_brigadier::{Requirement, argument, literal};
use plank_types::Identifier;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::{SuggestionData, suggest_from};
use crate::game::commands::arguments::IdentifierArgument;
use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, command_error_key_with};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let suggest = || suggest_from(|data: &SuggestionData| data.stopwatches.clone());
    let create = literal("create").then(argument("id", IdentifierArgument).runs(
        registry,
        |context, exec| {
            let id = context.argument::<Identifier>("id")?.clone();
            if !exec
                .state()
                .stopwatches
                .add(id.to_string(), crate::game::monotonic_ms())
            {
                return Err(command_error_key_with(
                    "commands.stopwatch.already_exists",
                    vec![id_arg(&id.to_string())],
                ));
            }
            exec.success(
                TextComponent::translatable_with(
                    "commands.stopwatch.create.success",
                    vec![id_arg(&id.to_string())],
                ),
                true,
            );
            Ok(1.into())
        },
    ));
    let query_id = argument("id", IdentifierArgument)
        .suggests_shared(suggest())
        .then(
            argument("scale", double_arg()).runs(registry, |context, exec| {
                query(context, exec, get_double(context, "scale")?)
            }),
        )
        .runs(registry, |context, exec| query(context, exec, 1.0));
    let query = literal("query").then(query_id);
    let restart = literal("restart").then(
        argument("id", IdentifierArgument)
            .suggests_shared(suggest())
            .runs(registry, |context, exec| {
                let id = context.argument::<Identifier>("id")?.clone();
                if !exec
                    .state()
                    .stopwatches
                    .restart(&id.to_string(), crate::game::monotonic_ms())
                {
                    return Err(does_not_exist(&id));
                }
                exec.success(
                    TextComponent::translatable_with(
                        "commands.stopwatch.restart.success",
                        vec![id_arg(&id.to_string())],
                    ),
                    true,
                );
                Ok(1.into())
            }),
    );
    let remove = literal("remove").then(
        argument("id", IdentifierArgument)
            .suggests_shared(suggest())
            .runs(registry, |context, exec| {
                let id = context.argument::<Identifier>("id")?.clone();
                if !exec.state().stopwatches.remove(&id.to_string()) {
                    return Err(does_not_exist(&id));
                }
                exec.success(
                    TextComponent::translatable_with(
                        "commands.stopwatch.remove.success",
                        vec![id_arg(&id.to_string())],
                    ),
                    true,
                );
                Ok(1.into())
            }),
    );
    registry.register(
        literal("stopwatch")
            .requires(Requirement::Level(LEVEL))
            .then(create)
            .then(query)
            .then(restart)
            .then(remove),
    );
}

/// `queryStopwatch`: the elapsed seconds, and `(int) (elapsed * scale)` as
/// the result (the saturating float-to-int cast is Java's).
fn query(
    context: &crate::game::commands::Context,
    exec: &mut crate::game::commands::Exec<'_>,
    scale: f64,
) -> CommandOutcome {
    let id = context.argument::<Identifier>("id")?.clone();
    let Some(stopwatch) = exec.state().stopwatches.get(&id.to_string()) else {
        return Err(does_not_exist(&id));
    };
    let elapsed = stopwatch.elapsed_seconds(crate::game::monotonic_ms());
    exec.success(
        TextComponent::translatable_with(
            "commands.stopwatch.query",
            vec![id_arg(&id.to_string()), TranslationArg::Double(elapsed)],
        ),
        true,
    );
    #[allow(clippy::cast_possible_truncation)] // Java's `(int) (elapsed * scale)` saturates too
    let result = (elapsed * scale) as i32;
    Ok(result.into())
}

/// The `translationArg(id)` of the messages: the id as a literal.
fn id_arg(text: &str) -> TranslationArg {
    TranslationArg::Component(TextComponent::text(text.to_owned()))
}

/// The missing-stopwatch error (`ERROR_DOES_NOT_EXIST`).
fn does_not_exist(id: &Identifier) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "commands.stopwatch.does_not_exist",
        vec![id_arg(&id.to_string())],
    )
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::SystemChat;

    use super::super::kill::tests::decoded;
    use super::super::setblock::test_support::{args, key, server};

    /// The score `$r` in the `points` objective.
    fn stored(server: &super::super::setblock::test_support::Server, holder: &str) -> i32 {
        server
            .state
            .scoreboard
            .board
            .score("points", holder)
            .map_or(-1, |score| score.value)
    }

    /// Create, duplicate, query (with its result), the missing-id failures,
    /// restart and remove — in both versions.
    #[test]
    fn create_query_restart_remove() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("scoreboard objectives add points dummy");
                server.chats();
                server.run("execute store result score $r points run stopwatch create test:main");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "commands.stopwatch.create.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["test:main"], "{version}");
                assert_eq!(stored(&server, "$r"), 1, "{version}");

                // A duplicate is the already-exists error.
                server.run("stopwatch create test:main");
                assert_eq!(
                    server.only_key(),
                    "commands.stopwatch.already_exists",
                    "{version}"
                );

                // Querying a fresh stopwatch reads ~0 seconds; the result is 0.
                server.run("execute store result score $r points run stopwatch query test:main");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(key(&chats[0]), "commands.stopwatch.query", "{version}");
                let queried = args(&chats[0]);
                assert_eq!(queried[0], "test:main", "{version}");
                assert_eq!(stored(&server, "$r"), 0, "{version}");

                // Missing ids fail query, restart and remove alike.
                for command in [
                    "stopwatch query test:gone",
                    "stopwatch restart test:gone",
                    "stopwatch remove test:gone",
                ] {
                    server.run(command);
                    let chats = server.chats();
                    assert_eq!(chats.len(), 1, "{version}: {command}: {chats:?}");
                    assert_eq!(
                        key(&chats[0]),
                        "commands.stopwatch.does_not_exist",
                        "{version}: {command}"
                    );
                    assert_eq!(args(&chats[0]), ["test:gone"], "{version}: {command}");
                }

                server.run("stopwatch restart test:main");
                assert_eq!(
                    server.only_key(),
                    "commands.stopwatch.restart.success",
                    "{version}"
                );
                server.run("stopwatch remove test:main");
                assert_eq!(
                    server.only_key(),
                    "commands.stopwatch.remove.success",
                    "{version}"
                );
                server.run("stopwatch query test:main");
                assert_eq!(
                    server.only_key(),
                    "commands.stopwatch.does_not_exist",
                    "{version}"
                );

                // `execute if stopwatch` on the missing id is the same error
                // (the `run` form's fork drops it silently, like vanilla's);
                // the bare form reports it.
                server.run("execute if stopwatch test:main 0.. run say yes");
                assert!(server.chats().is_empty(), "{version}");
                server.run("execute if stopwatch test:main 0..");
                assert_eq!(
                    server.only_key(),
                    "commands.stopwatch.does_not_exist",
                    "{version}"
                );
            });
        }
    }

    /// `execute if/unless stopwatch` reads the same store: a fresh timer is
    /// in `0..`, not in `5..`.
    #[test]
    fn execute_reads_the_store() {
        let mut server = server();
        server.run("stopwatch create test:main");
        server.chats();
        server.run("execute if stopwatch test:main 0.. run stopwatch restart test:main");
        assert_eq!(server.only_key(), "commands.stopwatch.restart.success");
        server.run("execute if stopwatch test:main 5..");
        assert_eq!(server.only_key(), "commands.execute.conditional.fail");
        server.run("execute unless stopwatch test:main 5.. run stopwatch restart test:main");
        assert_eq!(server.only_key(), "commands.stopwatch.restart.success");
        server.run("stopwatch remove test:main");
        server.chats();
        server.run("execute if stopwatch test:main 0.. run say gone");
        assert!(server.chats().is_empty());
        server.run("execute if stopwatch test:main 0..");
        assert_eq!(server.only_key(), "commands.stopwatch.does_not_exist");
    }

    /// Stopwatches run on the monotonic clock (`Util.getMillis`), not the
    /// wall clock: a fresh stopwatch's elapsed time against the monotonic
    /// clock is small and non-negative (against the wall clock a
    /// monotonic-anchored watch would read a huge negative).
    #[test]
    fn stopwatch_runs_on_the_monotonic_clock() {
        let mut server = server();
        server.run("stopwatch create test:mono");
        server.chats();
        let watch = server.state.stopwatches.get("test:mono").unwrap();
        let elapsed = watch.elapsed_ms(crate::game::monotonic_ms());
        assert!(
            (0..60_000).contains(&elapsed),
            "a fresh stopwatch is anchored on the monotonic clock: {elapsed}"
        );
    }

    /// Without level 2 the command is not in the tree.
    #[test]
    fn level_zero_has_no_stopwatch_command() {
        use super::super::kill::tests::two;
        let (mut server, bravo) = two();
        server.state.player_command(2, "stopwatch create test:main");
        let chats = decoded::<SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
