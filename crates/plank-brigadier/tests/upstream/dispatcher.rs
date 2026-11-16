// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `CommandDispatcherTest`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use plank_brigadier::BuiltInErrorType as K;
use plank_brigadier::arguments::{get_integer, integer};
use plank_brigadier::{
    CommandDispatcher, CommandSyntaxError, Requirement, StringReader, argument, built_in, literal,
};

use crate::common::{IntSrc, Mock, Src, built_in as kind, recorder};

const SOURCE: Src = Src(0);

fn input_with_offset(input: &str, offset: usize) -> StringReader {
    let mut reader = StringReader::new(input);
    reader.set_cursor(offset);
    reader
}

fn setup() -> (CommandDispatcher<Src>, Mock<Src>) {
    (CommandDispatcher::new(), Mock::returning(42))
}

fn expect_error(
    subject: &CommandDispatcher<Src>,
    input: &str,
    error: K,
    cursor: Option<usize>,
) -> CommandSyntaxError {
    let failure = subject.execute_input(input, SOURCE).unwrap_err();
    assert_eq!(failure.error_type(), kind(error), "{input}");
    if cursor.is_some() {
        assert_eq!(failure.cursor(), cursor, "{input}");
    }
    failure
}

#[test]
fn create_and_execute_command() {
    let (mut subject, command) = setup();
    subject.register(literal("foo").executes_command(command.command.clone()));
    assert_eq!(subject.execute_input("foo", SOURCE).unwrap(), 42);
    assert_eq!(command.calls(), 1);
}

#[test]
fn create_and_execute_offset_command() {
    let (mut subject, command) = setup();
    subject.register(literal("foo").executes_command(command.command.clone()));
    assert_eq!(
        subject
            .execute_reader(&input_with_offset("/foo", 1), SOURCE)
            .unwrap(),
        42
    );
    assert_eq!(command.calls(), 1);
}

#[test]
fn create_and_merge_commands() {
    let (mut subject, command) = setup();
    subject
        .register(literal("base").then(literal("foo").executes_command(command.command.clone())));
    subject
        .register(literal("base").then(literal("bar").executes_command(command.command.clone())));
    assert_eq!(subject.execute_input("base foo", SOURCE).unwrap(), 42);
    assert_eq!(subject.execute_input("base bar", SOURCE).unwrap(), 42);
    assert_eq!(command.calls(), 2);
}

#[test]
fn execute_unknown_command() {
    let (mut subject, _) = setup();
    subject.register(literal("bar"));
    subject.register(literal("baz"));
    expect_error(&subject, "foo", K::DispatcherUnknownCommand, Some(0));
}

#[test]
fn execute_impermissible_command() {
    let (mut subject, _) = setup();
    subject.register(literal("foo").requires(Requirement::custom(|_| false)));
    expect_error(&subject, "foo", K::DispatcherUnknownCommand, Some(0));
}

#[test]
fn execute_empty_command() {
    let (mut subject, _) = setup();
    subject.register(literal(""));
    expect_error(&subject, "", K::DispatcherUnknownCommand, Some(0));
}

#[test]
fn execute_unknown_subcommand() {
    let (mut subject, command) = setup();
    subject.register(literal("foo").executes_command(command.command.clone()));
    expect_error(&subject, "foo bar", K::DispatcherUnknownArgument, Some(4));
}

#[test]
fn execute_incorrect_literal() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo")
            .executes_command(command.command.clone())
            .then(literal("bar")),
    );
    expect_error(&subject, "foo baz", K::DispatcherUnknownArgument, Some(4));
}

#[test]
fn execute_ambiguous_incorrect_argument() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo")
            .executes_command(command.command.clone())
            .then(literal("bar"))
            .then(literal("baz")),
    );
    expect_error(
        &subject,
        "foo unknown",
        K::DispatcherUnknownArgument,
        Some(4),
    );
}

#[test]
fn execute_subcommand() {
    let (mut subject, command) = setup();
    let sub_command = Mock::returning(100);
    subject.register(
        literal("foo")
            .then(literal("a"))
            .then(literal("=").executes_command(sub_command.command.clone()))
            .then(literal("c"))
            .executes_command(command.command.clone()),
    );
    assert_eq!(subject.execute_input("foo =", SOURCE).unwrap(), 100);
    assert_eq!(sub_command.calls(), 1);
}

#[test]
fn parse_incomplete_literal() {
    let (mut subject, command) = setup();
    subject.register(literal("foo").then(literal("bar").executes_command(command.command.clone())));
    let parse = subject.parse("foo ", SOURCE);
    assert_eq!(parse.reader().remaining(), " ");
    assert_eq!(parse.context().nodes().len(), 1);
}

#[test]
fn parse_incomplete_argument() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo").then(argument("bar", integer()).executes_command(command.command.clone())),
    );
    let parse = subject.parse("foo ", SOURCE);
    assert_eq!(parse.reader().remaining(), " ");
    assert_eq!(parse.context().nodes().len(), 1);
}

#[test]
fn execute_ambiguous_parent_subcommand() {
    let (mut subject, command) = setup();
    let sub_command = Mock::returning(100);
    subject.register(
        literal("test")
            .then(argument("incorrect", integer()).executes_command(command.command.clone()))
            .then(
                argument("right", integer())
                    .then(argument("sub", integer()).executes_command(sub_command.command.clone())),
            ),
    );
    assert_eq!(subject.execute_input("test 1 2", SOURCE).unwrap(), 100);
    assert_eq!(sub_command.calls(), 1);
    assert_eq!(command.calls(), 0);
}

#[test]
fn execute_ambiguous_parent_subcommand_via_redirect() {
    let (mut subject, command) = setup();
    let sub_command = Mock::returning(100);
    let real = subject.register(
        literal("test")
            .then(argument("incorrect", integer()).executes_command(command.command.clone()))
            .then(
                argument("right", integer())
                    .then(argument("sub", integer()).executes_command(sub_command.command.clone())),
            ),
    );
    subject.register(literal("redirect").redirect(real));
    assert_eq!(subject.execute_input("redirect 1 2", SOURCE).unwrap(), 100);
    assert_eq!(sub_command.calls(), 1);
    assert_eq!(command.calls(), 0);
}

#[test]
fn execute_redirected_multiple_times() {
    let (mut subject, command) = setup();
    let concrete_node =
        subject.register(literal("actual").executes_command(command.command.clone()));
    let root = subject.root();
    let redirect_node = subject.register(literal("redirected").redirect(root));

    let input = "redirected redirected actual";
    let parse = subject.parse(input, SOURCE);
    let context = parse.context();
    assert_eq!(context.range().get(input), "redirected");
    assert_eq!(context.nodes().len(), 1);
    assert_eq!(context.root_node(), root);
    assert_eq!(context.nodes()[0].range(), context.range());
    assert_eq!(context.nodes()[0].node(), redirect_node);

    let child1 = context.child().unwrap();
    assert_eq!(child1.range().get(input), "redirected");
    assert_eq!(child1.nodes().len(), 1);
    assert_eq!(child1.root_node(), root);
    assert_eq!(child1.nodes()[0].range(), child1.range());
    assert_eq!(child1.nodes()[0].node(), redirect_node);

    let child2 = child1.child().unwrap();
    assert_eq!(child2.range().get(input), "actual");
    assert_eq!(child2.nodes().len(), 1);
    assert_eq!(child2.root_node(), root);
    assert_eq!(child2.nodes()[0].range(), child2.range());
    assert_eq!(child2.nodes()[0].node(), concrete_node);

    assert_eq!(subject.execute(&parse).unwrap(), 42);
    assert_eq!(command.calls(), 1);
}

#[test]
fn correct_execute_context_after_redirect() {
    let mut subject: CommandDispatcher<IntSrc> = CommandDispatcher::new();
    let root = subject.root();
    subject.register(literal::<IntSrc>("add").then(
        argument::<IntSrc, _>("value", integer()).redirect_with(root, |c| {
            Ok(IntSrc(c.source().0 + get_integer(c, "value")?))
        }),
    ));
    subject.register(literal("blank").redirect(root));
    subject.register(literal::<IntSrc>("run").executes(|c| Ok(c.source().0)));

    let run = |input: &str, source: i32| subject.execute_input(input, IntSrc(source)).unwrap();
    assert_eq!(run("run", 0), 0);
    assert_eq!(run("run", 1), 1);
    assert_eq!(run("add 5 run", 1), 1 + 5);
    assert_eq!(run("add 5 add 6 run", 2), 2 + 5 + 6);
    assert_eq!(run("add 5 blank run", 1), 1 + 5);
    assert_eq!(run("blank add 5 run", 1), 1 + 5);
    assert_eq!(run("add 5 blank add 6 run", 2), 2 + 5 + 6);
    assert_eq!(run("add 5 blank blank add 6 run", 2), 2 + 5 + 6);
}

#[test]
fn shared_redirect_and_execute_nodes() {
    let mut subject: CommandDispatcher<IntSrc> = CommandDispatcher::new();
    let root = subject.root();
    subject.register(
        literal::<IntSrc>("add").then(
            argument::<IntSrc, _>("value", integer())
                .redirect_with(root, |c| {
                    Ok(IntSrc(c.source().0 + get_integer(c, "value")?))
                })
                .executes(|c| Ok(c.source().0)),
        ),
    );
    assert_eq!(subject.execute_input("add 5", IntSrc(1)).unwrap(), 1);
    assert_eq!(
        subject.execute_input("add 5 add 6", IntSrc(1)).unwrap(),
        1 + 5
    );
}

#[test]
fn execute_redirected() {
    let (mut subject, command) = setup();
    let source1 = Src(1);
    let source2 = Src(2);
    let (s1, s2) = (source1.clone(), source2.clone());
    let modifier_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&modifier_calls);

    let concrete_node =
        subject.register(literal("actual").executes_command(command.command.clone()));
    let root = subject.root();
    let redirect_node = subject.register(literal("redirected").fork(root, move |context| {
        calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(*context.source(), SOURCE);
        Ok(vec![s1.clone(), s2.clone()])
    }));

    let input = "redirected actual";
    let parse = subject.parse(input, SOURCE);
    let context = parse.context();
    assert_eq!(context.range().get(input), "redirected");
    assert_eq!(context.nodes().len(), 1);
    assert_eq!(context.root_node(), root);
    assert_eq!(context.nodes()[0].range(), context.range());
    assert_eq!(context.nodes()[0].node(), redirect_node);
    assert_eq!(*context.source(), SOURCE);

    let parent = context.child().unwrap();
    assert_eq!(parent.range().get(input), "actual");
    assert_eq!(parent.nodes().len(), 1);
    assert_eq!(parent.nodes()[0].range(), parent.range());
    assert_eq!(parent.nodes()[0].node(), concrete_node);
    assert_eq!(*parent.source(), SOURCE);

    assert_eq!(subject.execute(&parse).unwrap(), 2);
    assert_eq!(modifier_calls.load(Ordering::SeqCst), 1);
    assert_eq!(command.sources(), vec![source1, source2]);
}

fn foo_tree(subject: &mut CommandDispatcher<Src>) -> plank_brigadier::NodeId {
    subject.register(
        literal("foo")
            .then(
                literal("bar")
                    .then(argument("value", integer()).executes(|c| Ok(get_integer(c, "value")?))),
            )
            .then(literal("awa").executes(|_| Ok(2))),
    )
}

#[test]
fn incomplete_redirect_should_throw() {
    let (mut subject, _) = setup();
    let foo = foo_tree(&mut subject);
    subject.register(literal("baz").redirect(foo));
    expect_error(&subject, "baz bar", K::DispatcherUnknownCommand, None);
}

#[test]
fn redirect_modifier_empty_result() {
    let (mut subject, _) = setup();
    let foo = foo_tree(&mut subject);
    subject.register(literal("baz").fork(foo, |_| Ok(Vec::new())));
    // No commands executed, so the result is 0.
    assert_eq!(subject.execute_input("baz bar 100", SOURCE).unwrap(), 0);
}

#[test]
fn execute_orphaned_subcommand() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo")
            .then(argument("bar", integer()))
            .executes_command(command.command.clone()),
    );
    expect_error(&subject, "foo 5", K::DispatcherUnknownCommand, Some(5));
}

#[test]
fn execute_invalid_other() {
    let (mut subject, command) = setup();
    let wrong_command = Mock::returning(0);
    subject.register(literal("w").executes_command(wrong_command.command.clone()));
    subject.register(literal("world").executes_command(command.command.clone()));
    assert_eq!(subject.execute_input("world", SOURCE).unwrap(), 42);
    assert_eq!(wrong_command.calls(), 0);
    assert_eq!(command.calls(), 1);
}

#[test]
fn parse_no_space_separator() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo").then(argument("bar", integer()).executes_command(command.command.clone())),
    );
    expect_error(&subject, "foo$", K::DispatcherUnknownCommand, Some(0));
}

#[test]
fn execute_invalid_subcommand() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo")
            .then(argument("bar", integer()))
            .executes_command(command.command.clone()),
    );
    expect_error(&subject, "foo bar", K::ReaderExpectedInt, Some(4));
}

#[test]
fn get_path() {
    let (mut subject, _) = setup();
    let bar = subject.build(literal("bar"));
    subject.register(literal("foo").then_node(bar));
    assert_eq!(subject.path(bar), vec!["foo".to_owned(), "bar".to_owned()]);
}

#[test]
fn find_node_exists() {
    let (mut subject, _) = setup();
    let bar = subject.build(literal("bar"));
    subject.register(literal("foo").then_node(bar));
    assert_eq!(subject.find_node(["foo", "bar"]), Some(bar));
}

#[test]
fn find_node_doesnt_exist() {
    let (subject, _) = setup();
    assert_eq!(subject.find_node(["foo", "bar"]), None);
}

#[test]
fn result_consumer_in_non_error_run() {
    let (mut subject, _) = setup();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let command = Mock::returning(5);
    subject.register(literal("foo").executes_command(command.command.clone()));
    assert_eq!(subject.execute_input("foo", SOURCE).unwrap(), 5);
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, true, 5)]);
}

#[test]
fn result_consumer_in_forked_non_error_run() {
    let mut subject: CommandDispatcher<IntSrc> = CommandDispatcher::new();
    let (log, consumer) = recorder::<IntSrc>();
    subject.set_consumer(consumer);
    subject.register(literal::<IntSrc>("foo").executes(|c| Ok(c.source().0)));
    let contexts = vec![IntSrc(9), IntSrc(10), IntSrc(11)];
    let root = subject.root();
    let forked = contexts.clone();
    subject.register(literal("repeat").fork(root, move |_| Ok(forked.clone())));
    assert_eq!(subject.execute_input("repeat foo", IntSrc(0)).unwrap(), 3);
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            (IntSrc(9), true, 9),
            (IntSrc(10), true, 10),
            (IntSrc(11), true, 11)
        ]
    );
}

#[test]
fn exception_in_non_forked_command() {
    let (mut subject, _) = setup();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let exception = built_in::reader_expected_bool();
    let command = Mock::failing(exception.clone());
    subject.register(literal("crash").executes_command(command.command.clone()));
    assert_eq!(
        subject.execute_input("crash", SOURCE).unwrap_err(),
        exception
    );
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, false, 0)]);
}

#[test]
fn exception_in_non_forked_redirected_command() {
    let (mut subject, _) = setup();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let exception = built_in::reader_expected_bool();
    let command = Mock::failing(exception.clone());
    subject.register(literal("crash").executes_command(command.command.clone()));
    let root = subject.root();
    subject.register(literal("redirect").redirect(root));
    assert_eq!(
        subject.execute_input("redirect crash", SOURCE).unwrap_err(),
        exception
    );
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, false, 0)]);
}

#[test]
fn exception_in_forked_redirected_command() {
    let (mut subject, _) = setup();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let command = Mock::failing(built_in::reader_expected_bool());
    subject.register(literal("crash").executes_command(command.command.clone()));
    let root = subject.root();
    subject.register(literal::<Src>("redirect").fork(root, |c| Ok(vec![c.source().clone()])));
    assert_eq!(subject.execute_input("redirect crash", SOURCE).unwrap(), 0);
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, false, 0)]);
}

#[test]
fn exception_in_non_forked_redirect() {
    let (mut subject, _) = setup();
    let exception = built_in::reader_expected_bool();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let command = Mock::returning(3);
    subject.register(literal("noop").executes_command(command.command.clone()));
    let root = subject.root();
    let thrown = exception.clone();
    subject.register(literal("redirect").redirect_with(root, move |_| Err(thrown.clone())));
    assert_eq!(
        subject.execute_input("redirect noop", SOURCE).unwrap_err(),
        exception
    );
    assert_eq!(command.calls(), 0);
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, false, 0)]);
}

#[test]
fn exception_in_forked_redirect() {
    let (mut subject, _) = setup();
    let exception = built_in::reader_expected_bool();
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let command = Mock::returning(3);
    subject.register(literal("noop").executes_command(command.command.clone()));
    let root = subject.root();
    subject.register(literal("redirect").fork(root, move |_| Err(exception.clone())));
    assert_eq!(subject.execute_input("redirect noop", SOURCE).unwrap(), 0);
    assert_eq!(command.calls(), 0);
    assert_eq!(*log.lock().unwrap(), vec![(SOURCE, false, 0)]);
}

#[test]
fn partial_exception_in_forked_redirect() {
    let (mut subject, _) = setup();
    let exception = built_in::reader_expected_bool();
    let other_source = Src(1);
    let rejected_source = Src(2);
    let (log, consumer) = recorder::<Src>();
    subject.set_consumer(consumer);
    let command = Mock::returning(3);
    subject.register(literal("run").executes_command(command.command.clone()));
    let root = subject.root();
    let split = vec![SOURCE, rejected_source.clone(), other_source.clone()];
    subject.register(literal("split").fork(root, move |_| Ok(split.clone())));
    let rejected = rejected_source.clone();
    subject.register(literal::<Src>("filter").fork(root, move |context| {
        if *context.source() == rejected {
            return Err(exception.clone());
        }
        Ok(vec![context.source().clone()])
    }));
    assert_eq!(
        subject.execute_input("split filter run", SOURCE).unwrap(),
        2
    );
    assert_eq!(command.sources(), vec![SOURCE, other_source.clone()]);
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            (rejected_source, false, 0),
            (SOURCE, true, 3),
            (other_source, true, 3)
        ]
    );
}

// --- Beyond upstream: the error rendering vanilla shows players. ---

#[test]
fn unknown_argument_message_and_context() {
    let (mut subject, command) = setup();
    subject.register(literal("foo").executes_command(command.command.clone()));
    let error = expect_error(&subject, "foo bar", K::DispatcherUnknownArgument, Some(4));
    assert_eq!(
        error.message(),
        "Incorrect argument for command at position 4: foo <--[HERE]"
    );
    assert_eq!(
        error.error_type().translation_key(),
        "command.unknown.argument"
    );
}

#[test]
fn range_error_arguments_in_vanilla_order() {
    let (mut subject, command) = setup();
    subject.register(
        literal("foo").then(
            argument("n", plank_brigadier::arguments::integer_range(0, 10))
                .executes_command(command.command.clone()),
        ),
    );
    let error = expect_error(&subject, "foo 11", K::IntegerTooHigh, Some(4));
    assert_eq!(
        error.raw_message().string(),
        "Integer must not be more than 10, found 11"
    );
    assert_eq!(
        error.args(),
        [
            plank_brigadier::MessageArg::Int(10),
            plank_brigadier::MessageArg::Int(11)
        ]
    );
}

#[derive(Clone, Debug, PartialEq)]
struct Op(u8);

impl plank_brigadier::Source for Op {
    fn permission_level(&self) -> u8 {
        self.0
    }
}

#[test]
fn level_requirements() {
    let mut subject = CommandDispatcher::<Op>::new();
    subject.register(
        literal("stop")
            .requires(Requirement::Level(4))
            .executes(|_| Ok(1)),
    );
    subject.register(literal("list").executes(|_| Ok(2)));
    let error = subject.execute_input("stop", Op(3)).unwrap_err();
    assert_eq!(error.error_type(), kind(K::DispatcherUnknownCommand));
    assert_eq!(subject.execute_input("stop", Op(4)).unwrap(), 1);
    assert_eq!(subject.execute_input("list", Op(0)).unwrap(), 2);
    assert_eq!(subject.all_usage(subject.root(), &Op(0), true), ["list"]);
    assert_eq!(
        subject.all_usage(subject.root(), &Op(0), false),
        ["stop", "list"]
    );
    assert!(Requirement::<Op>::Level(2).is_restricted());
    assert!(!Requirement::<Op>::Level(0).is_restricted());
    assert!(!Requirement::<Op>::Always.is_restricted());
}

#[test]
fn find_ambiguities_reports_overlapping_siblings() {
    let (mut subject, _) = setup();
    subject.register(
        literal("foo")
            .then(argument("a", integer()))
            .then(argument("b", integer())),
    );
    let mut found = Vec::new();
    subject.find_ambiguities(|parent, child, sibling, inputs| {
        let tree = subject.tree();
        found.push((
            tree.node(parent).name().to_owned(),
            tree.node(child).name().to_owned(),
            tree.node(sibling).name().to_owned(),
            inputs.to_vec(),
        ));
    });
    let examples = vec!["0".to_owned(), "123".to_owned(), "-123".to_owned()];
    assert_eq!(
        found,
        vec![
            (
                "foo".to_owned(),
                "a".to_owned(),
                "b".to_owned(),
                examples.clone()
            ),
            ("foo".to_owned(), "b".to_owned(), "a".to_owned(), examples),
        ]
    );
}
