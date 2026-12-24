//! `/random value|roll <range> [<sequence>]` and `/random reset ...` (vanilla
//! `RandomCommand`; the reset and the sequence forms are gamemaster commands — Paper
//! gates them on its `minecraft.command.random.*` permissions, which Plank's level model
//! reads as level 2): draws from the level random or from the world's saved random
//! sequences (the same store loot rolls), and resets them.

use plank_brigadier::arguments::{bool_arg, integer};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::loot::random::RandomSource as _;
use plank_types::text::TranslationArg;
use plank_types::{Identifier, TextComponent};

use super::admin_common::suggest_from;
use crate::game::chat::broadcast_announcement;
use crate::game::commands::arguments::{IdentifierArgument, IntBounds, IntRangeArgument};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, CommandSource, Context, Exec,
    command_error_key,
};

/// `Commands.LEVEL_GAMEMASTERS` (Paper: `minecraft.command.random.*`, read as level 2).
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let value = draw_tree(registry, "value", false);
    let roll = draw_tree(registry, "roll", true);
    let reset = literal("reset")
        // Paper's `minecraft.command.random.reset` predicate: like its custom
        // predicates, the node is not restricted in the packet.
        .requires(Requirement::custom(|s: &CommandSource| {
            s.permissions.has_level(LEVEL)
        }))
        .then(reset_all(registry))
        .then(reset_one(registry));
    registry.register(literal("random").then(value).then(roll).then(reset));
}

/// `drawRandomValueTree`: the range, then the gamemaster-only named sequence.
fn draw_tree(registry: &mut CommandRegistry, name: &'static str, announce: bool) -> Builder {
    let sequence = sequence_argument()
        // Paper's `minecraft.command.random.sequence.*` predicate (see above).
        .requires(Requirement::custom(|s: &CommandSource| {
            s.permissions.has_level(LEVEL)
        }))
        .runs(registry, move |context, exec| {
            let id = context.argument::<Identifier>("sequence")?;
            sample(context, exec, announce, Some(id))
        });
    let range = argument("range", IntRangeArgument)
        .runs(registry, move |context, exec| {
            sample(context, exec, announce, None)
        })
        .then(sequence);
    literal(name).then(range)
}

/// The `sequence` argument with the created sequences as suggestions.
fn sequence_argument() -> Builder {
    argument("sequence", IdentifierArgument)
        .suggests_shared(suggest_from(|data| data.random_sequences.clone()))
}

/// `reset * [<seed> [<includeWorldSeed> [<includeSequenceId>]]]`.
fn reset_all(registry: &mut CommandRegistry) -> Builder {
    let include_id = argument("includeSequenceId", bool_arg()).runs(registry, |context, exec| {
        let seed = *context.argument::<i32>("seed")?;
        let include_seed = *context.argument::<bool>("includeWorldSeed")?;
        let include_id = *context.argument::<bool>("includeSequenceId")?;
        Ok(reset_all_sequences(exec, Some((seed, include_seed, include_id))).into())
    });
    let include_seed = argument("includeWorldSeed", bool_arg())
        .runs(registry, |context, exec| {
            let seed = *context.argument::<i32>("seed")?;
            let include_seed = *context.argument::<bool>("includeWorldSeed")?;
            Ok(reset_all_sequences(exec, Some((seed, include_seed, true))).into())
        })
        .then(include_id);
    let seed = argument("seed", integer())
        .runs(registry, |context, exec| {
            let seed = *context.argument::<i32>("seed")?;
            Ok(reset_all_sequences(exec, Some((seed, true, true))).into())
        })
        .then(include_seed);
    literal("*")
        .runs(registry, |_, exec| {
            Ok(reset_all_sequences(exec, None).into())
        })
        .then(seed)
}

/// `reset <sequence> [<seed> [<includeWorldSeed> [<includeSequenceId>]]]`.
fn reset_one(registry: &mut CommandRegistry) -> Builder {
    let include_id = argument("includeSequenceId", bool_arg()).runs(registry, |context, exec| {
        let seed = *context.argument::<i32>("seed")?;
        let include_seed = *context.argument::<bool>("includeWorldSeed")?;
        let include_id = *context.argument::<bool>("includeSequenceId")?;
        reset_sequence(context, exec, Some((seed, include_seed, include_id)))
    });
    let include_seed = argument("includeWorldSeed", bool_arg())
        .runs(registry, |context, exec| {
            let seed = *context.argument::<i32>("seed")?;
            let include_seed = *context.argument::<bool>("includeWorldSeed")?;
            reset_sequence(context, exec, Some((seed, include_seed, true)))
        })
        .then(include_id);
    let seed = argument("seed", integer())
        .runs(registry, |context, exec| {
            let seed = *context.argument::<i32>("seed")?;
            reset_sequence(context, exec, Some((seed, true, true)))
        })
        .then(include_seed);
    sequence_argument()
        .runs(registry, |context, exec| {
            reset_sequence(context, exec, None)
        })
        .then(seed)
}

/// `RandomCommand.randomSample`.
fn sample(
    context: &Context,
    exec: &mut Exec<'_>,
    announce: bool,
    sequence: Option<&Identifier>,
) -> CommandOutcome {
    let range = *context.argument::<IntBounds>("range")?;
    let min = range.min.unwrap_or(i32::MIN);
    let max = range.max.unwrap_or(i32::MAX);
    let span = i64::from(max) - i64::from(min);
    let state = exec.state();
    let context_world = &mut state.block_changes.context;
    let value = if let Some(id) = sequence {
        // Vanilla creates the sequence before the range checks.
        let random = context_world.loot_sequences.get(&id.to_string());
        check_span(span)?;
        random.next_int_between_inclusive(min, max)
    } else {
        check_span(span)?;
        context_world.random.next_int_between_inclusive(min, max)
    };
    if announce {
        let message = TextComponent::translatable_with(
            "commands.random.roll",
            vec![
                TranslationArg::Component(exec.source().display_name.clone()),
                TranslationArg::Int(value),
                TranslationArg::Int(min),
                TranslationArg::Int(max),
            ],
        );
        broadcast_announcement(exec.state(), message);
    } else {
        exec.success(
            TextComponent::translatable_with(
                "commands.random.sample.success",
                vec![TranslationArg::Int(value)],
            ),
            false,
        );
    }
    Ok(value.into())
}

fn check_span(span: i64) -> Result<(), plank_brigadier::CommandSyntaxError> {
    if span == 0 {
        Err(command_error_key(
            "commands.random.error.range_too_small",
            Vec::new(),
        ))
    } else if span >= 2_147_483_647 {
        Err(command_error_key(
            "commands.random.error.range_too_large",
            Vec::new(),
        ))
    } else {
        Ok(())
    }
}

/// `RandomCommand.resetSequence` (with and without the seed parameters).
fn reset_sequence(
    context: &Context,
    exec: &mut Exec<'_>,
    params: Option<(i32, bool, bool)>,
) -> CommandOutcome {
    let id = context.argument::<Identifier>("sequence")?.clone();
    let sequences = &mut exec.state().block_changes.context.loot_sequences;
    match params {
        None => sequences.reset(&id.to_string()),
        Some((salt, include_seed, include_id)) => {
            sequences.reset_with(&id.to_string(), salt, include_seed, include_id);
        }
    }
    exec.success(
        TextComponent::translatable(
            "commands.random.reset.success",
            vec![TextComponent::text(id.to_string())],
        ),
        false,
    );
    Ok(1.into())
}

/// `RandomCommand.resetAllSequences` (and the defaults form): returns the count.
fn reset_all_sequences(exec: &mut Exec<'_>, params: Option<(i32, bool, bool)>) -> i32 {
    let sequences = &mut exec.state().block_changes.context.loot_sequences;
    if let Some((salt, include_seed, include_id)) = params {
        sequences.set_defaults(salt, include_seed, include_id);
    }
    let count = sequences.clear();
    let count = i32::try_from(count).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.random.reset.all.success",
            vec![TranslationArg::Int(count)],
        ),
        false,
    );
    count
}

#[cfg(test)]
mod tests {
    use plank_game::loot::random::RandomSequences;
    use plank_game::loot::random::RandomSource as _;

    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{args, key, server};

    /// The expected draws of a freshly reset sequence, computed on a side store.
    fn expected(
        seed: i64,
        salt: i32,
        include_seed: bool,
        include_id: bool,
        id: &str,
        draws: usize,
    ) -> Vec<i32> {
        let mut sequences = RandomSequences::new(seed);
        sequences.reset_with(id, salt, include_seed, include_id);
        (0..draws)
            .map(|_| sequences.get(id).next_int_between_inclusive(1, 100))
            .collect()
    }

    /// Value and roll draw from the named sequence in order; resets recreate it.
    #[test]
    fn sequence_draws() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, _bravo) = two();
                let seed = server
                    .state
                    .block_changes
                    .context
                    .loot_sequences
                    .world_seed();
                // Resetting one sequence reports it; the draws that follow come from
                // the reset seed.
                server.run("random reset test:seq 42");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.random.reset.success",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0]), ["test:seq"], "{version}");
                let want = expected(seed, 42, true, true, "test:seq", 2);
                server.run("random value 1..100 test:seq");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.random.sample.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), [want[0].to_string()], "{version}");

                // Roll announces to everyone (and draws the next value).
                server.run("random roll 1..100 test:seq");
                let chats = server.chats();
                let roll = chats
                    .iter()
                    .find(|c| key(c) == "commands.random.roll")
                    .expect("the roll broadcast");
                assert_eq!(
                    args(roll),
                    vec![
                        "Alex".to_owned(),
                        want[1].to_string(),
                        "1".to_owned(),
                        "100".to_owned()
                    ],
                    "{version}"
                );

                // Resetting all reports the count and clears the store.
                server.run("random reset *");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.random.reset.all.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["1"], "{version}");
                server.run("random reset *");
                let chats = server.chats();
                assert_eq!(args(&chats[0]), ["0"], "{version}");
            });
        }
    }

    /// The seed defaults of `reset * <salt> <includeWorldSeed> <includeSequenceId>`
    /// govern later draws of new sequences.
    #[test]
    fn reset_all_defaults() {
        let mut server = server();
        let seed = server
            .state
            .block_changes
            .context
            .loot_sequences
            .world_seed();
        server.run("random reset * 7 false false");
        assert_eq!(server.only_key(), "commands.random.reset.all.success");
        let want = expected(seed, 7, false, false, "test:other", 1);
        server.run("random value 1..100 test:other");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.random.sample.success");
        assert_eq!(args(&chats[0]), [want[0].to_string()]);
    }

    /// Range failures and the level-random draw.
    #[test]
    fn ranges() {
        let mut server = server();
        server.run("random value 5..5");
        assert_eq!(server.only_key(), "commands.random.error.range_too_small");
        server.run("random value ..");
        // `..` alone does not parse.
        let chats = server.chats();
        assert!(!key(&chats[0]).contains("range_too"), "{chats:?}");
        server.run("random value -2147483648..2147483647");
        assert_eq!(server.only_key(), "commands.random.error.range_too_large");
        server.run("random value 2147483646..2147483647");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.random.sample.success");
        let value: i32 = args(&chats[0])[0].parse().unwrap();
        assert!((2_147_483_646..=2_147_483_647).contains(&value));
    }

    /// Anyone may draw from the level random; the sequence form and reset need level 2.
    #[test]
    fn permissions() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "random value 1..100");
        let chats = {
            use super::super::kill::tests::decoded;
            use plank_protocol::packets::play::SystemChat;
            decoded::<SystemChat>(&bravo)
        };
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "commands.random.sample.success");

        server
            .state
            .player_command(2, "random value 1..100 test:seq");
        server.state.player_command(2, "random reset *");
        let chats = {
            use super::super::kill::tests::decoded;
            use plank_protocol::packets::play::SystemChat;
            decoded::<SystemChat>(&bravo)
        };
        // Bravo's recorder still holds the first answer; the last two are refusals.
        let keys: Vec<String> = chats.iter().map(|c| key(&c.content)).collect();
        assert_eq!(keys.len(), 3, "{keys:?}");
        assert!(keys[1].contains("unknown"), "{keys:?}");
        assert!(keys[2].contains("unknown"), "{keys:?}");
        let _ = &server;
    }

    /// A named sequence exists even when the range is refused; a refused range draws nothing.
    #[test]
    fn refused_ranges_create_the_sequence_but_draw_nothing() {
        let mut server = server();
        let level_random = server.state.block_changes.context.random.clone();
        server.run("random value 5..5");
        server.chats();
        let mut before = level_random;
        let mut after = server.state.block_changes.context.random.clone();
        assert_eq!(after.next_long(), before.next_long());
        server.run("random value 5..5 test:refused");
        assert_eq!(server.only_key(), "commands.random.error.range_too_small");
        server.run("random reset *");
        let chats = server.chats();
        assert_eq!(args(&chats[0]), ["1"]);
    }
}
