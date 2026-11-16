// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `AbstractCommandNodeTest` (run for each node kind), `LiteralCommandNodeTest`,
//! `ArgumentCommandNodeTest` and `RootCommandNodeTest`.

use std::sync::Arc;

use plank_brigadier::BuiltInErrorType as K;
use plank_brigadier::arguments::{argument_types_equal, integer, integer_range};
use plank_brigadier::{
    CannotAddRoot, CommandContextBuilder, CommandTree, NodeId, StringRange, StringReader,
    Suggestion, SuggestionsBuilder, argument, literal,
};

use crate::common::{Mock, Src, built_in};

/// The node kinds `AbstractCommandNodeTest` runs against, each in a fresh tree.
fn each_kind() -> Vec<(CommandTree<Src>, NodeId)> {
    let mut literal_tree = CommandTree::new();
    let literal_node = literal_tree.build(literal("foo"));
    let mut argument_tree = CommandTree::new();
    let argument_node = argument_tree.build(argument("foo", integer()));
    let root_tree = CommandTree::new();
    let root = root_tree.root();
    vec![
        (literal_tree, literal_node),
        (argument_tree, argument_node),
        (root_tree, root),
    ]
}

#[test]
fn add_child() {
    for (mut tree, node) in each_kind() {
        let child1 = tree.build(literal("child1"));
        tree.add_child(node, child1).unwrap();
        let child2 = tree.build(literal("child2"));
        tree.add_child(node, child2).unwrap();
        let child1_again = tree.build(literal("child1"));
        tree.add_child(node, child1_again).unwrap();
        assert_eq!(tree.node(node).children().len(), 2);
    }
}

#[test]
fn add_child_merges_grandchildren() {
    for (mut tree, node) in each_kind() {
        let first = tree.build(literal("child").then(literal("grandchild1")));
        tree.add_child(node, first).unwrap();
        let second = tree.build(literal("child").then(literal("grandchild2")));
        tree.add_child(node, second).unwrap();
        assert_eq!(tree.node(node).children().len(), 1);
        let child = tree.node(node).children()[0];
        assert_eq!(tree.node(child).children().len(), 2);
    }
}

#[test]
fn add_child_preserves_command() {
    let command = Mock::<Src>::returning(0).command;
    for (mut tree, node) in each_kind() {
        let first = tree.build(literal("child").executes_command(command.clone()));
        tree.add_child(node, first).unwrap();
        let second = tree.build(literal("child"));
        tree.add_child(node, second).unwrap();
        let child = tree.node(node).children()[0];
        assert!(Arc::ptr_eq(tree.node(child).command().unwrap(), &command));
    }
}

#[test]
fn add_child_overwrites_command() {
    let command = Mock::<Src>::returning(0).command;
    for (mut tree, node) in each_kind() {
        let first = tree.build(literal("child"));
        tree.add_child(node, first).unwrap();
        let second = tree.build(literal("child").executes_command(command.clone()));
        tree.add_child(node, second).unwrap();
        let child = tree.node(node).children()[0];
        assert!(Arc::ptr_eq(tree.node(child).command().unwrap(), &command));
    }
}

fn context_builder(tree: &CommandTree<Src>) -> CommandContextBuilder<Src> {
    CommandContextBuilder::new(Src(0), tree.root(), 0)
}

/// Asserts Guava `EqualsTester` semantics over groups of nodes built in one tree.
fn node_equality_groups(tree: &CommandTree<Src>, groups: &[[NodeId; 2]]) {
    for (i, group) in groups.iter().enumerate() {
        assert!(tree.nodes_equal(group[0], group[1]), "group {i}");
        for (j, other) in groups.iter().enumerate() {
            if i != j {
                assert!(!tree.nodes_equal(group[0], other[0]), "groups {i} and {j}");
            }
        }
    }
}

// --- LiteralCommandNodeTest ---

fn literal_setup() -> (CommandTree<Src>, NodeId) {
    let mut tree = CommandTree::new();
    let node = tree.build(literal("foo"));
    (tree, node)
}

#[test]
fn literal_parse() {
    let (tree, node) = literal_setup();
    let mut reader = StringReader::new("foo bar");
    tree.parse_node(node, &mut reader, &mut context_builder(&tree))
        .unwrap();
    assert_eq!(reader.remaining(), " bar");
}

#[test]
fn literal_parse_exact() {
    let (tree, node) = literal_setup();
    let mut reader = StringReader::new("foo");
    tree.parse_node(node, &mut reader, &mut context_builder(&tree))
        .unwrap();
    assert_eq!(reader.remaining(), "");
}

#[test]
fn literal_parse_similar() {
    let (tree, node) = literal_setup();
    let mut reader = StringReader::new("foobar");
    let error = tree
        .parse_node(node, &mut reader, &mut context_builder(&tree))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::LiteralIncorrect));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn literal_parse_invalid() {
    let (tree, node) = literal_setup();
    let mut reader = StringReader::new("bar");
    let error = tree
        .parse_node(node, &mut reader, &mut context_builder(&tree))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::LiteralIncorrect));
    assert_eq!(error.cursor(), Some(0));
    assert_eq!(error.raw_message().string(), "Expected literal foo");
}

#[test]
fn literal_usage() {
    let (tree, node) = literal_setup();
    assert_eq!(tree.node(node).usage_text(), "foo");
}

#[test]
fn literal_suggestions() {
    let (tree, node) = literal_setup();
    let builder = context_builder(&tree);
    let suggest = |input: &str| {
        tree.list_suggestions(
            node,
            &builder.build(input),
            SuggestionsBuilder::new(input, 0),
        )
        .unwrap()
    };
    assert_eq!(
        suggest("").list(),
        [Suggestion::new(StringRange::at(0), "foo")]
    );
    assert!(suggest("foo").is_empty());
    assert!(suggest("food").is_empty());
    assert!(suggest("b").is_empty());
    // Literal suggestions are case-insensitive although parsing is not.
    assert_eq!(
        suggest("FO").list(),
        [Suggestion::new(StringRange::between(0, 2), "foo")]
    );
}

#[test]
fn literal_equals() {
    let command = Mock::<Src>::returning(0).command;
    let mut tree = CommandTree::new();
    let mut pair = |make: &dyn Fn() -> plank_brigadier::ArgumentBuilder<Src>| {
        [tree.build(make()), tree.build(make())]
    };
    let groups = [
        pair(&|| literal("foo")),
        pair(&|| literal("bar").executes_command(command.clone())),
        pair(&|| literal("bar")),
        pair(&|| literal("foo").then(literal("bar"))),
    ];
    node_equality_groups(&tree, &groups);
}

#[test]
fn literal_create_builder() {
    let (tree, node) = literal_setup();
    let builder = tree.create_builder(node).unwrap();
    assert_eq!(builder.literal_text(), tree.node(node).literal());
    assert_eq!(builder.requirement(), tree.node(node).requirement());
    assert!(builder.command().is_none() && tree.node(node).command().is_none());
}

// --- ArgumentCommandNodeTest ---

fn argument_setup() -> (CommandTree<Src>, NodeId) {
    let mut tree = CommandTree::new();
    let node = tree.build(argument("foo", integer()));
    (tree, node)
}

#[test]
fn argument_parse() {
    let (tree, node) = argument_setup();
    let mut context = context_builder(&tree);
    let mut reader = StringReader::new("123 456");
    tree.parse_node(node, &mut reader, &mut context).unwrap();
    let parsed = context.argument("foo").unwrap();
    assert_eq!(parsed.result().downcast_ref::<i32>(), Some(&123));
}

#[test]
fn argument_usage() {
    let (tree, node) = argument_setup();
    assert_eq!(tree.node(node).usage_text(), "<foo>");
}

#[test]
fn argument_suggestions() {
    let (tree, node) = argument_setup();
    let result = tree
        .list_suggestions(
            node,
            &context_builder(&tree).build(""),
            SuggestionsBuilder::new("", 0),
        )
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn argument_equals() {
    let command = Mock::<Src>::returning(0).command;
    let mut tree = CommandTree::new();
    let mut pair = |make: &dyn Fn() -> plank_brigadier::ArgumentBuilder<Src>| {
        [tree.build(make()), tree.build(make())]
    };
    let groups = [
        pair(&|| argument("foo", integer())),
        pair(&|| argument("foo", integer()).executes_command(command.clone())),
        pair(&|| argument("bar", integer_range(-100, 100))),
        pair(&|| argument("foo", integer_range(-100, 100))),
        pair(&|| argument("foo", integer()).then(argument("bar", integer()))),
    ];
    node_equality_groups(&tree, &groups);
}

#[test]
fn argument_create_builder() {
    let (tree, node) = argument_setup();
    let builder = tree.create_builder(node).unwrap();
    assert_eq!(builder.name(), tree.node(node).name());
    assert!(argument_types_equal(
        &**builder.argument_type().unwrap(),
        &**tree.node(node).argument_type().unwrap()
    ));
    assert_eq!(builder.requirement(), tree.node(node).requirement());
    assert!(builder.command().is_none() && tree.node(node).command().is_none());
}

// --- RootCommandNodeTest ---

#[test]
fn root_parse() {
    let tree: CommandTree<Src> = CommandTree::new();
    let mut reader = StringReader::new("hello world");
    tree.parse_node(tree.root(), &mut reader, &mut context_builder(&tree))
        .unwrap();
    assert_eq!(reader.cursor(), 0);
}

#[test]
fn root_add_child_no_root() {
    let mut tree: CommandTree<Src> = CommandTree::new();
    let root = tree.root();
    assert_eq!(tree.add_child(root, root), Err(CannotAddRoot));
}

#[test]
fn root_usage() {
    let tree: CommandTree<Src> = CommandTree::new();
    assert_eq!(tree.node(tree.root()).usage_text(), "");
}

#[test]
fn root_suggestions() {
    let tree: CommandTree<Src> = CommandTree::new();
    let result = tree
        .list_suggestions(
            tree.root(),
            &context_builder(&tree).build(""),
            SuggestionsBuilder::new("", 0),
        )
        .unwrap();
    assert!(result.is_empty());
}

#[test]
fn root_create_builder() {
    let tree: CommandTree<Src> = CommandTree::new();
    assert!(tree.create_builder(tree.root()).is_none());
}

#[test]
fn root_equals() {
    let empty_a: CommandTree<Src> = CommandTree::new();
    let empty_b: CommandTree<Src> = CommandTree::new();
    let with_foo = || {
        let mut tree: CommandTree<Src> = CommandTree::new();
        let foo = tree.build(literal("foo"));
        let root = tree.root();
        tree.add_child(root, foo).unwrap();
        tree
    };
    let (foo_a, foo_b) = (with_foo(), with_foo());
    assert!(empty_a.structurally_equal(empty_a.root(), &empty_b, empty_b.root()));
    assert!(foo_a.structurally_equal(foo_a.root(), &foo_b, foo_b.root()));
    assert!(!empty_a.structurally_equal(empty_a.root(), &foo_a, foo_a.root()));
}
