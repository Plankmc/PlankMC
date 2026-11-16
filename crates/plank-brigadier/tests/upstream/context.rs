// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `CommandContextTest`, `ContextChainTest` and `ParsedArgumentTest`.

use plank_brigadier::{
    ArgumentError, CommandContext, CommandContextBuilder, CommandDispatcher, CommandTree,
    ContextChain, NodeId, ParsedArgument, Stage, StringRange, StringReader, literal,
};

use crate::common::{Mock, Src, recorder};

fn some_nodes() -> (NodeId, NodeId, NodeId, NodeId) {
    // Distinct node ids standing in for Mockito's node mocks.
    let mut tree: CommandTree<Src> = CommandTree::new();
    let a = tree.build(literal("a"));
    let b = tree.build(literal("b"));
    let c = tree.build(literal("c"));
    let d = tree.build(literal("d"));
    (a, b, c, d)
}

fn builder() -> CommandContextBuilder<Src> {
    let (root, _, _, _) = some_nodes();
    CommandContextBuilder::new(Src(0), root, 0)
}

#[test]
fn get_argument_nonexistent() {
    let context = builder().build("");
    assert_eq!(
        context.argument::<i32>("foo"),
        Err(ArgumentError::NotFound { name: "foo".into() })
    );
}

#[test]
fn get_argument_wrong_type() {
    let mut builder = builder();
    builder.with_argument("foo", ParsedArgument::of(0, 1, 123i32));
    let context = builder.build("123");
    assert!(matches!(
        context.argument::<String>("foo"),
        Err(ArgumentError::WrongType { .. })
    ));
}

#[test]
fn get_argument() {
    let mut builder = builder();
    builder.with_argument("foo", ParsedArgument::of(0, 1, 123i32));
    let context = builder.build("123");
    assert_eq!(context.argument::<i32>("foo"), Ok(&123));
}

#[test]
fn source() {
    assert_eq!(*builder().build("").source(), Src(0));
}

#[test]
fn root_node() {
    let (root, _, _, _) = some_nodes();
    assert_eq!(
        CommandContextBuilder::new(Src(0), root, 0)
            .build("")
            .root_node(),
        root
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn equals() {
    let (root_node, other_root_node, node, other_node) = some_nodes();
    let source = Src(0);
    let other_source = Src(1);
    let command = Mock::<Src>::returning(0).command;
    let other_command = Mock::<Src>::returning(0).command;
    let make = |source: &Src,
                root: NodeId,
                configure: &dyn Fn(&mut CommandContextBuilder<Src>),
                input: &str|
     -> CommandContext<Src> {
        let mut builder = CommandContextBuilder::new(source.clone(), root, 0);
        configure(&mut builder);
        builder.build(input)
    };
    let with_nodes = |first: NodeId, second: NodeId| {
        let mut b = CommandContextBuilder::new(source.clone(), root_node, 0);
        // `withNode` reads the node's modifier and fork flag from a tree holding the ids.
        let mut tree: CommandTree<Src> = CommandTree::new();
        for name in ["a", "b", "c", "d"] {
            let _ = tree.build(literal(name));
        }
        b.with_node(&tree, first, StringRange::between(0, 3));
        b.with_node(&tree, second, StringRange::between(4, 6));
        b.build("123 456")
    };
    let none = |_: &mut CommandContextBuilder<Src>| {};
    let groups: Vec<[CommandContext<Src>; 2]> = vec![
        [
            make(&source, root_node, &none, ""),
            make(&source, root_node, &none, ""),
        ],
        [
            make(&source, other_root_node, &none, ""),
            make(&source, other_root_node, &none, ""),
        ],
        [
            make(&other_source, root_node, &none, ""),
            make(&other_source, root_node, &none, ""),
        ],
        [
            make(
                &source,
                root_node,
                &|b| {
                    b.with_command(Some(command.clone()));
                },
                "",
            ),
            make(
                &source,
                root_node,
                &|b| {
                    b.with_command(Some(command.clone()));
                },
                "",
            ),
        ],
        [
            make(
                &source,
                root_node,
                &|b| {
                    b.with_command(Some(other_command.clone()));
                },
                "",
            ),
            make(
                &source,
                root_node,
                &|b| {
                    b.with_command(Some(other_command.clone()));
                },
                "",
            ),
        ],
        [
            make(
                &source,
                root_node,
                &|b| {
                    b.with_argument("foo", ParsedArgument::of(0, 1, 123i32));
                },
                "123",
            ),
            make(
                &source,
                root_node,
                &|b| {
                    b.with_argument("foo", ParsedArgument::of(0, 1, 123i32));
                },
                "123",
            ),
        ],
        [with_nodes(node, other_node), with_nodes(node, other_node)],
        [with_nodes(other_node, node), with_nodes(other_node, node)],
    ];
    for (i, group) in groups.iter().enumerate() {
        assert_eq!(group[0], group[1], "group {i}");
        for (j, other) in groups.iter().enumerate() {
            if i != j {
                assert_ne!(group[0], other[0], "groups {i} and {j}");
            }
        }
    }
}

#[test]
fn execute_all_for_single_command() {
    let (log, consumer) = recorder::<Src>();
    let command = Mock::<Src>::returning(4);
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(literal("foo").executes_command(command.command.clone()));
    let compile_source = Src(1);
    let result = dispatcher.parse("foo", compile_source);
    let top_context = result.context().build("foo");
    let chain = ContextChain::try_flatten(&top_context).unwrap();
    let runtime_source = Src(2);
    assert_eq!(
        chain
            .execute_all(runtime_source.clone(), &consumer)
            .unwrap(),
        4
    );
    assert_eq!(command.sources(), vec![runtime_source.clone()]);
    assert_eq!(*log.lock().unwrap(), vec![(runtime_source, true, 4)]);
}

#[test]
fn execute_all_for_redirected_command() {
    let (log, consumer) = recorder::<Src>();
    let command = Mock::<Src>::returning(4);
    let redirected_source = Src(3);
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(literal("foo").executes_command(command.command.clone()));
    let root = dispatcher.root();
    let redirected = redirected_source.clone();
    dispatcher.register(literal("bar").redirect_with(root, move |_| Ok(redirected.clone())));
    let result = dispatcher.parse("bar foo", Src(1));
    let top_context = result.context().build("bar foo");
    let chain = ContextChain::try_flatten(&top_context).unwrap();
    assert_eq!(chain.execute_all(Src(2), &consumer).unwrap(), 4);
    assert_eq!(command.sources(), vec![redirected_source.clone()]);
    assert_eq!(*log.lock().unwrap(), vec![(redirected_source, true, 4)]);
}

#[test]
fn single_stage_execution() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(literal("foo").executes(|_| Ok(1)));
    let result = dispatcher.parse("foo", Src(0));
    let top_context = result.context().build("foo");
    let chain = ContextChain::try_flatten(&top_context).unwrap();
    assert_eq!(chain.stage(), Stage::Execute);
    assert_eq!(*chain.top_context(), top_context);
    assert!(chain.next_stage().is_none());
}

#[test]
fn multi_stage_execution() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(literal("foo").executes(|_| Ok(1)));
    let root = dispatcher.root();
    dispatcher.register(literal("bar").redirect(root));
    let result = dispatcher.parse("bar bar foo", Src(0));
    let top_context = result.context().build("bar bar foo");

    let stage0 = ContextChain::try_flatten(&top_context).unwrap();
    assert_eq!(stage0.stage(), Stage::Modify);
    assert_eq!(*stage0.top_context(), top_context);

    let stage1 = stage0.next_stage().unwrap();
    assert_eq!(stage1.stage(), Stage::Modify);
    assert_eq!(stage1.top_context(), top_context.child().unwrap());

    let stage2 = stage1.next_stage().unwrap();
    assert_eq!(stage2.stage(), Stage::Execute);
    assert_eq!(
        stage2.top_context(),
        top_context.child().unwrap().child().unwrap()
    );
    assert!(stage2.next_stage().is_none());
}

#[test]
fn missing_execute() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(literal("foo").executes(|_| Ok(1)));
    let root = dispatcher.root();
    dispatcher.register(literal("bar").redirect(root));
    let result = dispatcher.parse("bar bar", Src(0));
    let top_context = result.context().build("bar bar");
    assert!(ContextChain::try_flatten(&top_context).is_none());
}

#[test]
fn parsed_argument_equals() {
    let groups = [
        [
            ParsedArgument::of(0, 3, "bar".to_owned()),
            ParsedArgument::of(0, 3, "bar".to_owned()),
        ],
        [
            ParsedArgument::of(3, 6, "baz".to_owned()),
            ParsedArgument::of(3, 6, "baz".to_owned()),
        ],
        [
            ParsedArgument::of(6, 9, "baz".to_owned()),
            ParsedArgument::of(6, 9, "baz".to_owned()),
        ],
    ];
    for (i, group) in groups.iter().enumerate() {
        assert_eq!(group[0], group[1]);
        for (j, other) in groups.iter().enumerate() {
            if i != j {
                assert_ne!(group[0], other[0]);
            }
        }
    }
}

#[test]
fn parsed_argument_get_raw() {
    let reader = StringReader::new("0123456789");
    let argument = ParsedArgument::of(2, 5, String::new());
    assert_eq!(argument.range().get_from(&reader), "234");
}
