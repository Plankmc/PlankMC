// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `CommandDispatcherUsagesTest`.

use plank_brigadier::{CommandDispatcher, NodeId, Requirement, StringReader, literal};

use crate::common::{Mock, Src};

const SOURCE: Src = Src(0);

fn subject() -> CommandDispatcher<Src> {
    let command = Mock::<Src>::returning(0).command;
    let c = || command.clone();
    let never = || Requirement::custom(|_: &Src| false);
    let mut subject = CommandDispatcher::new();
    subject.register(
        literal("a")
            .then(
                literal("1")
                    .then(literal("i").executes_command(c()))
                    .then(literal("ii").executes_command(c())),
            )
            .then(
                literal("2")
                    .then(literal("i").executes_command(c()))
                    .then(literal("ii").executes_command(c())),
            ),
    );
    subject.register(literal("b").then(literal("1").executes_command(c())));
    subject.register(literal("c").executes_command(c()));
    subject.register(literal("d").requires(never()).executes_command(c()));
    subject.register(
        literal("e").executes_command(c()).then(
            literal("1")
                .executes_command(c())
                .then(literal("i").executes_command(c()))
                .then(literal("ii").executes_command(c())),
        ),
    );
    subject.register(
        literal("f")
            .then(
                literal("1")
                    .then(literal("i").executes_command(c()))
                    .then(literal("ii").executes_command(c()).requires(never())),
            )
            .then(
                literal("2")
                    .then(literal("i").executes_command(c()).requires(never()))
                    .then(literal("ii").executes_command(c())),
            ),
    );
    subject.register(
        literal("g")
            .executes_command(c())
            .then(literal("1").then(literal("i").executes_command(c()))),
    );
    subject.register(
        literal("h")
            .executes_command(c())
            .then(literal("1").then(literal("i").executes_command(c())))
            .then(literal("2").then(literal("i").then(literal("ii").executes_command(c()))))
            .then(literal("3").executes_command(c())),
    );
    subject.register(
        literal("i")
            .executes_command(c())
            .then(literal("1").executes_command(c()))
            .then(literal("2").executes_command(c())),
    );
    let root = subject.root();
    subject.register(literal("j").redirect(root));
    let h = get(&subject, "h");
    subject.register(literal("k").redirect(h));
    subject
}

fn get(subject: &CommandDispatcher<Src>, command: &str) -> NodeId {
    get_reader(subject, &StringReader::new(command))
}

fn get_reader(subject: &CommandDispatcher<Src>, command: &StringReader) -> NodeId {
    subject
        .parse_reader(command, SOURCE)
        .context()
        .nodes()
        .last()
        .unwrap()
        .node()
}

#[test]
fn all_usage_no_commands() {
    let subject: CommandDispatcher<Src> = CommandDispatcher::new();
    assert!(subject.all_usage(subject.root(), &SOURCE, true).is_empty());
}

#[test]
fn smart_usage_no_commands() {
    let subject: CommandDispatcher<Src> = CommandDispatcher::new();
    assert!(subject.smart_usage(subject.root(), &SOURCE).is_empty());
}

#[test]
fn all_usage_root() {
    let subject = subject();
    let results = subject.all_usage(subject.root(), &SOURCE, true);
    assert_eq!(
        results,
        [
            "a 1 i", "a 1 ii", "a 2 i", "a 2 ii", "b 1", "c", "e", "e 1", "e 1 i", "e 1 ii",
            "f 1 i", "f 2 ii", "g", "g 1 i", "h", "h 1 i", "h 2 i ii", "h 3", "i", "i 1", "i 2",
            "j ...", "k -> h",
        ]
    );
}

#[test]
fn smart_usage_root() {
    let subject = subject();
    let results = subject.smart_usage(subject.root(), &SOURCE);
    let expected: Vec<(NodeId, String)> = [
        ("a", "a (1|2)"),
        ("b", "b 1"),
        ("c", "c"),
        ("e", "e [1]"),
        ("f", "f (1|2)"),
        ("g", "g [1]"),
        ("h", "h [1|2|3]"),
        ("i", "i [1|2]"),
        ("j", "j ..."),
        ("k", "k -> h"),
    ]
    .into_iter()
    .map(|(node, usage)| (get(&subject, node), usage.to_owned()))
    .collect();
    assert_eq!(results, expected);
}

fn expected_h(subject: &CommandDispatcher<Src>) -> Vec<(NodeId, String)> {
    [("h 1", "[1] i"), ("h 2", "[2] i ii"), ("h 3", "[3]")]
        .into_iter()
        .map(|(node, usage)| (get(subject, node), usage.to_owned()))
        .collect()
}

#[test]
fn smart_usage_h() {
    let subject = subject();
    let results = subject.smart_usage(get(&subject, "h"), &SOURCE);
    assert_eq!(results, expected_h(&subject));
}

#[test]
fn smart_usage_offset_h() {
    let subject = subject();
    let mut offset_h = StringReader::new("/|/|/h");
    offset_h.set_cursor(5);
    let results = subject.smart_usage(get_reader(&subject, &offset_h), &SOURCE);
    assert_eq!(results, expected_h(&subject));
}
