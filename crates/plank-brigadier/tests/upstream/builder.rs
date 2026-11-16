// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `ArgumentBuilderTest`, `LiteralArgumentBuilderTest` and `RequiredArgumentBuilderTest`.

use std::sync::Arc;

use plank_brigadier::arguments::{argument_types_equal, integer};
use plank_brigadier::builder::BuilderChild;
use plank_brigadier::{ArgumentBuilder, ArgumentType, CommandTree, argument, literal};

use crate::common::{Mock, Src};

fn testable_builder() -> ArgumentBuilder<Src> {
    literal("testable")
}

#[test]
fn arguments() {
    let builder = testable_builder().then(argument("bar", integer()));
    assert_eq!(builder.arguments().len(), 1);
    let BuilderChild::Builder(child) = &builder.arguments()[0] else {
        panic!("expected a child builder");
    };
    assert_eq!(child.name(), "bar");
    // The built child is structurally the same as building the argument on its own.
    let mut tree = CommandTree::new();
    let parent = tree.build(builder);
    let built = tree.node(parent).children()[0];
    let alone = tree.build(argument("bar", integer()));
    assert!(tree.nodes_equal(built, alone));
}

#[test]
fn redirect() {
    let tree: CommandTree<Src> = CommandTree::new();
    let target = tree.root();
    let builder = testable_builder().redirect(target);
    assert_eq!(builder.redirect_target(), Some(target));
}

#[test]
#[should_panic(expected = "Cannot forward a node with children")]
fn redirect_with_child() {
    let tree: CommandTree<Src> = CommandTree::new();
    let _ = testable_builder()
        .then(literal("foo"))
        .redirect(tree.root());
}

#[test]
#[should_panic(expected = "Cannot add children to a redirected node")]
fn then_with_redirect() {
    let tree: CommandTree<Src> = CommandTree::new();
    let _ = testable_builder()
        .redirect(tree.root())
        .then(literal("foo"));
}

#[test]
fn literal_build() {
    let mut tree: CommandTree<Src> = CommandTree::new();
    let node = tree.build(literal("foo"));
    assert_eq!(tree.node(node).literal(), Some("foo"));
}

#[test]
fn literal_build_with_executor() {
    let command = Mock::<Src>::returning(0).command;
    let mut tree = CommandTree::new();
    let node = tree.build(literal("foo").executes_command(command.clone()));
    assert_eq!(tree.node(node).literal(), Some("foo"));
    assert!(Arc::ptr_eq(tree.node(node).command().unwrap(), &command));
}

#[test]
fn literal_build_with_children() {
    let mut tree: CommandTree<Src> = CommandTree::new();
    let node = tree.build(
        literal("foo")
            .then(argument("bar", integer()))
            .then(argument("baz", integer())),
    );
    assert_eq!(tree.node(node).children().len(), 2);
}

#[test]
fn required_build() {
    let ty: Arc<dyn ArgumentType<Src>> = Arc::new(integer());
    let mut tree = CommandTree::new();
    let node = tree.build(ArgumentBuilder::argument_shared("foo", Arc::clone(&ty)));
    assert_eq!(tree.node(node).name(), "foo");
    assert!(Arc::ptr_eq(tree.node(node).argument_type().unwrap(), &ty));
}

#[test]
fn required_build_with_executor() {
    let ty: Arc<dyn ArgumentType<Src>> = Arc::new(integer());
    let command = Mock::<Src>::returning(0).command;
    let mut tree = CommandTree::new();
    let node = tree.build(
        ArgumentBuilder::argument_shared("foo", Arc::clone(&ty)).executes_command(command.clone()),
    );
    assert_eq!(tree.node(node).name(), "foo");
    assert!(argument_types_equal(
        &**tree.node(node).argument_type().unwrap(),
        &*ty
    ));
    assert!(Arc::ptr_eq(tree.node(node).command().unwrap(), &command));
}

#[test]
fn required_build_with_children() {
    let mut tree: CommandTree<Src> = CommandTree::new();
    let node = tree.build(
        argument("foo", integer())
            .then(argument("bar", integer()))
            .then(argument("baz", integer())),
    );
    assert_eq!(tree.node(node).children().len(), 2);
}
