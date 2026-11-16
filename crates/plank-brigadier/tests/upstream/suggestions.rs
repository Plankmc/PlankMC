// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `CommandSuggestionsTest`.

use plank_brigadier::arguments::{get_string, integer, word};
use plank_brigadier::{
    CommandDispatcher, StringRange, StringReader, Suggestion, Suggestions, argument, literal,
};

use crate::common::Src;

const SOURCE: Src = Src(0);

fn input_with_offset(input: &str, offset: usize) -> StringReader {
    let mut reader = StringReader::new(input);
    reader.set_cursor(offset);
    reader
}

fn suggestions(range: StringRange, texts: &[&str]) -> Vec<Suggestion> {
    texts
        .iter()
        .map(|text| Suggestion::new(range, *text))
        .collect()
}

fn check(result: &Suggestions, range: StringRange, texts: &[&str]) {
    assert_eq!(result.range(), range);
    assert_eq!(result.list(), suggestions(range, texts));
}

fn test_suggestions(
    subject: &CommandDispatcher<Src>,
    contents: &str,
    cursor: usize,
    range: StringRange,
    texts: &[&str],
) {
    let result = subject.completion_suggestions_at(&subject.parse(contents, SOURCE), cursor);
    check(&result, range, texts);
}

fn foo_bar_baz() -> CommandDispatcher<Src> {
    let mut subject = CommandDispatcher::new();
    subject.register(literal("foo"));
    subject.register(literal("bar"));
    subject.register(literal("baz"));
    subject
}

fn parent_foo_bar_baz() -> CommandDispatcher<Src> {
    let mut subject = CommandDispatcher::new();
    subject.register(
        literal("parent")
            .then(literal("foo"))
            .then(literal("bar"))
            .then(literal("baz")),
    );
    subject
}

#[test]
fn root_commands() {
    let subject = foo_bar_baz();
    let result = subject.completion_suggestions(&subject.parse("", SOURCE));
    check(&result, StringRange::at(0), &["bar", "baz", "foo"]);
}

#[test]
fn root_commands_with_input_offset() {
    let subject = foo_bar_baz();
    let result =
        subject.completion_suggestions(&subject.parse_reader(&input_with_offset("OOO", 3), SOURCE));
    check(&result, StringRange::at(3), &["bar", "baz", "foo"]);
}

#[test]
fn root_commands_partial() {
    let subject = foo_bar_baz();
    let result = subject.completion_suggestions(&subject.parse("b", SOURCE));
    check(&result, StringRange::between(0, 1), &["bar", "baz"]);
}

#[test]
fn root_commands_partial_with_input_offset() {
    let subject = foo_bar_baz();
    let result =
        subject.completion_suggestions(&subject.parse_reader(&input_with_offset("Zb", 1), SOURCE));
    check(&result, StringRange::between(1, 2), &["bar", "baz"]);
}

#[test]
fn sub_commands() {
    let subject = parent_foo_bar_baz();
    let result = subject.completion_suggestions(&subject.parse("parent ", SOURCE));
    check(&result, StringRange::at(7), &["bar", "baz", "foo"]);
}

#[test]
fn moving_cursor_sub_commands() {
    let mut subject = CommandDispatcher::new();
    subject.register(
        literal("parent_one")
            .then(literal("faz"))
            .then(literal("fbz"))
            .then(literal("gaz")),
    );
    subject.register(literal("parent_two"));
    let input = "parent_one faz ";
    let s = &subject;
    test_suggestions(
        s,
        input,
        0,
        StringRange::at(0),
        &["parent_one", "parent_two"],
    );
    test_suggestions(
        s,
        input,
        1,
        StringRange::between(0, 1),
        &["parent_one", "parent_two"],
    );
    test_suggestions(
        s,
        input,
        7,
        StringRange::between(0, 7),
        &["parent_one", "parent_two"],
    );
    test_suggestions(s, input, 8, StringRange::between(0, 8), &["parent_one"]);
    test_suggestions(s, input, 10, StringRange::at(0), &[]);
    test_suggestions(s, input, 11, StringRange::at(11), &["faz", "fbz", "gaz"]);
    test_suggestions(s, input, 12, StringRange::between(11, 12), &["faz", "fbz"]);
    test_suggestions(s, input, 13, StringRange::between(11, 13), &["faz"]);
    test_suggestions(s, input, 14, StringRange::at(0), &[]);
    test_suggestions(s, input, 15, StringRange::at(0), &[]);
}

#[test]
fn sub_commands_partial() {
    let subject = parent_foo_bar_baz();
    let result = subject.completion_suggestions(&subject.parse("parent b", SOURCE));
    check(&result, StringRange::between(7, 8), &["bar", "baz"]);
}

#[test]
fn sub_commands_partial_with_input_offset() {
    let subject = parent_foo_bar_baz();
    let parse = subject.parse_reader(&input_with_offset("junk parent b", 5), SOURCE);
    let result = subject.completion_suggestions(&parse);
    check(&result, StringRange::between(12, 13), &["bar", "baz"]);
}

fn actual_sub_redirect() -> CommandDispatcher<Src> {
    let mut subject = CommandDispatcher::new();
    let actual = subject.register(literal("actual").then(literal("sub")));
    subject.register(literal("redirect").redirect(actual));
    subject
}

#[test]
fn redirect() {
    let subject = actual_sub_redirect();
    let result = subject.completion_suggestions(&subject.parse("redirect ", SOURCE));
    check(&result, StringRange::at(9), &["sub"]);
}

#[test]
fn redirect_partial() {
    let subject = actual_sub_redirect();
    let result = subject.completion_suggestions(&subject.parse("redirect s", SOURCE));
    check(&result, StringRange::between(9, 10), &["sub"]);
}

#[test]
fn moving_cursor_redirect() {
    let mut subject = CommandDispatcher::new();
    let actual_one = subject.register(
        literal("actual_one")
            .then(literal("faz"))
            .then(literal("fbz"))
            .then(literal("gaz")),
    );
    subject.register(literal("actual_two"));
    subject.register(literal("redirect_one").redirect(actual_one));
    subject.register(literal("redirect_two").redirect(actual_one));
    let input = "redirect_one faz ";
    let s = &subject;
    test_suggestions(
        s,
        input,
        0,
        StringRange::at(0),
        &["actual_one", "actual_two", "redirect_one", "redirect_two"],
    );
    test_suggestions(
        s,
        input,
        9,
        StringRange::between(0, 9),
        &["redirect_one", "redirect_two"],
    );
    test_suggestions(s, input, 10, StringRange::between(0, 10), &["redirect_one"]);
    test_suggestions(s, input, 12, StringRange::at(0), &[]);
    test_suggestions(s, input, 13, StringRange::at(13), &["faz", "fbz", "gaz"]);
    test_suggestions(s, input, 14, StringRange::between(13, 14), &["faz", "fbz"]);
    test_suggestions(s, input, 15, StringRange::between(13, 15), &["faz"]);
    test_suggestions(s, input, 16, StringRange::at(0), &[]);
    test_suggestions(s, input, 17, StringRange::at(0), &[]);
}

#[test]
fn redirect_partial_with_input_offset() {
    let subject = actual_sub_redirect();
    let parse = subject.parse_reader(&input_with_offset("/redirect s", 1), SOURCE);
    let result = subject.completion_suggestions(&parse);
    check(&result, StringRange::between(10, 11), &["sub"]);
}

#[test]
fn redirect_lots() {
    let mut subject = CommandDispatcher::new();
    let lp = subject.register(literal("redirect"));
    subject.register(
        literal("redirect").then(literal("loop").then(argument("loop", integer()).redirect(lp))),
    );
    let result =
        subject.completion_suggestions(&subject.parse("redirect loop 1 loop 02 loop 003 ", SOURCE));
    check(&result, StringRange::at(33), &["loop"]);
}

#[test]
fn redirect_contextual_argument() {
    let mut subject = CommandDispatcher::new();
    let actual = subject.register(literal("actual").then(argument("arg_one", word()).then(
        argument("arg_two", word()).suggests(|context, mut builder| {
            let arg_one = get_string(context, "arg_one")?;
            builder.suggest(format!("contextual_{arg_one}"));
            Ok(builder.build())
        }),
    )));
    subject.register(literal("redirect").redirect(actual));
    let result = subject.completion_suggestions(&subject.parse("redirect first ", SOURCE));
    check(&result, StringRange::at(15), &["contextual_first"]);
}

#[test]
fn execute_simulation() {
    let mut subject = CommandDispatcher::new();
    let execute = subject.register(literal("execute"));
    subject.register(
        literal("execute")
            .then(literal("as").then(argument("name", word()).redirect(execute)))
            .then(literal("store").then(argument("name", word()).redirect(execute)))
            .then(literal("run").executes(|_| Ok(0))),
    );
    let parse = subject.parse("execute as Dinnerbone as", SOURCE);
    assert!(subject.completion_suggestions(&parse).is_empty());
}

#[test]
fn execute_simulation_partial() {
    let mut subject = CommandDispatcher::new();
    let execute = subject.register(literal("execute"));
    subject.register(
        literal("execute")
            .then(
                literal("as")
                    .then(literal("bar").redirect(execute))
                    .then(literal("baz").redirect(execute)),
            )
            .then(literal("store").then(argument("name", word()).redirect(execute)))
            .then(literal("run").executes(|_| Ok(0))),
    );
    let parse = subject.parse("execute as bar as ", SOURCE);
    let result = subject.completion_suggestions(&parse);
    check(&result, StringRange::at(18), &["bar", "baz"]);
}
