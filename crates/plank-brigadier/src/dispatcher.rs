// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! [`CommandDispatcher`]: registers, parses, executes and completes commands.

use std::fmt;
use std::sync::Arc;

use crate::builder::ArgumentBuilder;
use crate::context::{CommandContext, CommandContextBuilder, ContextChain, ResultConsumer};
use crate::error::{CommandSyntaxError, built_in};
use crate::java;
use crate::reader::{ARGUMENT_SEPARATOR, StringReader};
use crate::suggestion::{Suggestions, SuggestionsBuilder};
use crate::tree::{CannotAddRoot, CommandTree, NodeId, Source};

/// Receives `(parent, child, sibling, inputs)` from [`CommandDispatcher::find_ambiguities`].
type AmbiguityConsumer<'a> = dyn FnMut(NodeId, NodeId, NodeId, &[String]) + 'a;

/// The outcome of [`CommandDispatcher::parse`] (`ParseResults<S>`): the context built so far,
/// the reader where parsing stopped, and the error of every candidate node that failed at that
/// point (in the order they were tried).
///
/// Parsing never fails as such: if the reader [`can_read`](StringReader::can_read), the input
/// was not fully parsed.
pub struct ParseResults<S> {
    context: CommandContextBuilder<S>,
    reader: StringReader,
    exceptions: Vec<(NodeId, CommandSyntaxError)>,
}

impl<S> ParseResults<S> {
    /// Assembles parse results.
    pub fn new(
        context: CommandContextBuilder<S>,
        reader: StringReader,
        exceptions: Vec<(NodeId, CommandSyntaxError)>,
    ) -> Self {
        Self {
            context,
            reader,
            exceptions,
        }
    }

    /// The parsed context (`getContext()`).
    pub fn context(&self) -> &CommandContextBuilder<S> {
        &self.context
    }

    /// The reader, positioned where parsing stopped (`getReader()`).
    pub fn reader(&self) -> &StringReader {
        &self.reader
    }

    /// Why each candidate failed at the stopping point (`getExceptions()`).
    pub fn exceptions(&self) -> &[(NodeId, CommandSyntaxError)] {
        &self.exceptions
    }
}

impl<S: fmt::Debug> fmt::Debug for ParseResults<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParseResults")
            .field("context", &self.context)
            .field("reader", &self.reader)
            .field("exceptions", &self.exceptions)
            .finish()
    }
}

/// The command dispatcher (`CommandDispatcher<S>`), generic over the command source `S`.
///
/// It owns the [`CommandTree`]. Parsing and execution follow Brigadier exactly, including the
/// candidate selection (literal match first, else all arguments in registration order; the
/// first fully parsed, error-free candidate wins) and redirect/fork semantics.
pub struct CommandDispatcher<S> {
    tree: CommandTree<S>,
    consumer: Option<ResultConsumer<S>>,
}

impl<S: 'static> Default for CommandDispatcher<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> fmt::Debug for CommandDispatcher<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandDispatcher")
            .field("tree", &self.tree)
            .finish_non_exhaustive()
    }
}

impl<S: 'static> CommandDispatcher<S> {
    /// A dispatcher with an empty tree.
    pub fn new() -> Self {
        Self::with_tree(CommandTree::new())
    }

    /// A dispatcher over an existing tree (`new CommandDispatcher(root)`).
    pub fn with_tree(tree: CommandTree<S>) -> Self {
        Self {
            tree,
            consumer: None,
        }
    }

    /// The tree.
    pub fn tree(&self) -> &CommandTree<S> {
        &self.tree
    }

    /// The tree, mutably (to add nodes directly).
    pub fn tree_mut(&mut self) -> &mut CommandTree<S> {
        &mut self.tree
    }

    /// The root node (`getRoot()`).
    pub fn root(&self) -> NodeId {
        self.tree.root()
    }

    /// Builds `command` and adds it under the root, merging with an existing command of the
    /// same name (`register`). Returns the built node, which is the one in the tree unless it
    /// was merged into an existing node (as in Brigadier).
    pub fn register(&mut self, command: ArgumentBuilder<S>) -> NodeId {
        let node = self.tree.build(command);
        let root = self.tree.root();
        // A built node is never the root.
        let _ = self.tree.add_child(root, node);
        node
    }

    /// Builds a detached node (`builder.build()`), e.g. to pass to
    /// [`ArgumentBuilder::then_node`].
    pub fn build(&mut self, builder: ArgumentBuilder<S>) -> NodeId {
        self.tree.build(builder)
    }

    /// Adds `child` under `parent` with merge semantics (`addChild`).
    pub fn add_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), CannotAddRoot> {
        self.tree.add_child(parent, child)
    }

    /// Sets the callback told about the result of every command run (`setConsumer`).
    pub fn set_consumer(
        &mut self,
        consumer: impl Fn(&CommandContext<S>, bool, i32) + Send + Sync + 'static,
    ) {
        self.consumer = Some(Arc::new(consumer));
    }

    /// The result consumer, if one was set.
    pub fn consumer(&self) -> Option<&ResultConsumer<S>> {
        self.consumer.as_ref()
    }

    /// A path of names from the root to `target`, following children only (no redirects);
    /// empty if not found (`getPath`).
    pub fn path(&self, target: NodeId) -> Vec<String> {
        let mut stack = Vec::new();
        if self.find_path(self.tree.root(), target, &mut stack) {
            stack
                .into_iter()
                .filter(|node| *node != self.tree.root())
                .map(|node| self.tree.node(node).name().to_owned())
                .collect()
        } else {
            Vec::new()
        }
    }

    fn find_path(&self, node: NodeId, target: NodeId, stack: &mut Vec<NodeId>) -> bool {
        stack.push(node);
        if node == target {
            return true;
        }
        for &child in self.tree.node(node).children() {
            if self.find_path(child, target, stack) {
                return true;
            }
        }
        stack.pop();
        false
    }

    /// The node at `path` (child names from the root), if any (`findNode`).
    pub fn find_node<I>(&self, path: I) -> Option<NodeId>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let mut node = self.tree.root();
        for name in path {
            node = self.tree.node(node).child(name.as_ref())?;
        }
        Some(node)
    }

    /// Reports, for every pair of siblings, the example inputs of one that the other also
    /// accepts (`findAmbiguities`). The callback gets `(parent, child, sibling, inputs)`.
    pub fn find_ambiguities(&self, mut consumer: impl FnMut(NodeId, NodeId, NodeId, &[String])) {
        self.find_ambiguities_at(self.tree.root(), &mut consumer);
    }

    fn find_ambiguities_at(&self, node: NodeId, consumer: &mut AmbiguityConsumer<'_>) {
        let children = self.tree.node(node).children();
        for &child in children {
            for &sibling in children {
                if child == sibling {
                    continue;
                }
                let mut matches: Vec<String> = Vec::new();
                for input in self.tree.node(child).examples() {
                    if self.tree.node(sibling).is_valid_input(&input) && !matches.contains(&input) {
                        matches.push(input);
                    }
                }
                if !matches.is_empty() {
                    consumer(node, child, sibling, &matches);
                }
            }
            self.find_ambiguities_at(child, consumer);
        }
    }

    fn redirect_usage(&self, redirect: NodeId) -> String {
        if redirect == self.tree.root() {
            "...".to_owned()
        } else {
            format!("-> {}", self.tree.node(redirect).usage_text())
        }
    }
}

impl<S: Source + 'static> CommandDispatcher<S> {
    /// Every executable path below `node` in simple form (`literal <arg>`), one per line;
    /// redirects end in `...` (to the root) or `-> target`. With `restricted`, nodes `source`
    /// cannot use are skipped (`getAllUsage`).
    pub fn all_usage(&self, node: NodeId, source: &S, restricted: bool) -> Vec<String> {
        let mut result = Vec::new();
        self.all_usage_at(node, source, &mut result, "", restricted);
        result
    }

    fn all_usage_at(
        &self,
        id: NodeId,
        source: &S,
        result: &mut Vec<String>,
        prefix: &str,
        restricted: bool,
    ) {
        let node = self.tree.node(id);
        if restricted && !node.can_use(source) {
            return;
        }
        if node.command().is_some() {
            result.push(prefix.to_owned());
        }
        if let Some(redirect) = node.redirect() {
            let redirect = self.redirect_usage(redirect);
            if prefix.is_empty() {
                result.push(format!("{} {redirect}", node.usage_text()));
            } else {
                result.push(format!("{prefix} {redirect}"));
            }
        } else {
            for &child in node.children() {
                let usage = self.tree.node(child).usage_text();
                let next = if prefix.is_empty() {
                    usage
                } else {
                    format!("{prefix} {usage}")
                };
                self.all_usage_at(child, source, result, &next, restricted);
            }
        }
    }

    /// The usage of each child of `node` that `source` can use, in "smart" form
    /// (`[optional]`, `(either|or)`, `<arg>`), in child order (`getSmartUsage`).
    pub fn smart_usage(&self, node: NodeId, source: &S) -> Vec<(NodeId, String)> {
        let optional = self.tree.node(node).command().is_some();
        self.tree
            .node(node)
            .children()
            .iter()
            .filter_map(|&child| {
                self.smart_usage_at(child, source, optional, false)
                    .map(|usage| (child, usage))
            })
            .collect()
    }

    fn smart_usage_at(&self, id: NodeId, source: &S, optional: bool, deep: bool) -> Option<String> {
        let node = self.tree.node(id);
        if !node.can_use(source) {
            return None;
        }
        let this = if optional {
            format!("[{}]", node.usage_text())
        } else {
            node.usage_text()
        };
        let child_optional = node.command().is_some();
        let (open, close) = if child_optional {
            ("[", "]")
        } else {
            ("(", ")")
        };
        if deep {
            return Some(this);
        }
        if let Some(redirect) = node.redirect() {
            return Some(format!("{this} {}", self.redirect_usage(redirect)));
        }
        let children: Vec<NodeId> = node
            .children()
            .iter()
            .copied()
            .filter(|&child| self.tree.node(child).can_use(source))
            .collect();
        if let [only] = children.as_slice() {
            if let Some(usage) = self.smart_usage_at(*only, source, child_optional, child_optional)
            {
                return Some(format!("{this} {usage}"));
            }
        } else if children.len() > 1 {
            let mut child_usage: Vec<String> = Vec::new();
            for &child in &children {
                if let Some(usage) = self.smart_usage_at(child, source, child_optional, true)
                    && !child_usage.contains(&usage)
                {
                    child_usage.push(usage);
                }
            }
            if let [usage] = child_usage.as_slice() {
                let usage = if child_optional {
                    format!("[{usage}]")
                } else {
                    usage.clone()
                };
                return Some(format!("{this} {usage}"));
            } else if child_usage.len() > 1 {
                let alternatives: Vec<String> = children
                    .iter()
                    .map(|&child| self.tree.node(child).usage_text())
                    .collect();
                return Some(format!("{this} {open}{}{close}", alternatives.join("|")));
            }
        }
        Some(this)
    }
}

/// The most redirects one command may follow (`execute run execute run …`). Each one nests the
/// parse and its context, so a line without a limit could use up the thread's stack.
pub const MAX_REDIRECTS: usize = 256;

impl<S: Source + Clone + 'static> CommandDispatcher<S> {
    /// Parses `input` for `source` (`parse(String, S)`).
    pub fn parse(&self, input: &str, source: S) -> ParseResults<S> {
        self.parse_reader(&StringReader::new(input), source)
    }

    /// Parses from the reader's cursor (`parse(StringReader, S)`), e.g. after a leading `/`.
    pub fn parse_reader(&self, reader: &StringReader, source: S) -> ParseResults<S> {
        let context = CommandContextBuilder::new(source, self.tree.root(), reader.cursor());
        self.parse_nodes(self.tree.root(), reader, &context, 0)
    }

    fn parse_nodes(
        &self,
        node: NodeId,
        original_reader: &StringReader,
        context_so_far: &CommandContextBuilder<S>,
        redirects: usize,
    ) -> ParseResults<S> {
        let source = context_so_far.source();
        let mut errors: Vec<(NodeId, CommandSyntaxError)> = Vec::new();
        let mut potentials: Vec<ParseResults<S>> = Vec::new();
        for &child in self.tree.relevant_nodes(node, original_reader) {
            let child_node = self.tree.node(child);
            if !child_node.can_use(source) {
                continue;
            }
            let mut context = context_so_far.copy();
            let mut reader = original_reader.clone();
            let parsed = self
                .tree
                .parse_node(child, &mut reader, &mut context)
                .and_then(|()| {
                    if reader.can_read() && reader.peek() != ARGUMENT_SEPARATOR {
                        Err(built_in::dispatcher_expected_argument_separator()
                            .with_context(&reader))
                    } else {
                        Ok(())
                    }
                });
            if let Err(error) = parsed {
                errors.push((child, error));
                continue;
            }
            context.with_command(child_node.command().cloned());
            let redirect = child_node.redirect();
            if reader.can_read_length(if redirect.is_none() { 2 } else { 1 }) {
                reader.skip();
                if let Some(target) = redirect {
                    if redirects >= MAX_REDIRECTS {
                        errors.push((
                            child,
                            built_in::dispatcher_unknown_command().with_context(&reader),
                        ));
                        continue;
                    }
                    let child_context =
                        CommandContextBuilder::new(source.clone(), target, reader.cursor());
                    let parse = self.parse_nodes(target, &reader, &child_context, redirects + 1);
                    context.with_child(parse.context);
                    return ParseResults::new(context, parse.reader, parse.exceptions);
                }
                potentials.push(self.parse_nodes(child, &reader, &context, redirects));
            } else {
                potentials.push(ParseResults::new(context, reader, Vec::new()));
            }
        }
        if potentials.is_empty() {
            return ParseResults::new(context_so_far.clone(), original_reader.clone(), errors);
        }
        // Stable: fully parsed first, then error-free first; ties keep registration order.
        potentials.sort_by_key(|parse| (parse.reader.can_read(), !parse.exceptions.is_empty()));
        potentials.swap_remove(0)
    }

    /// Parses and executes `input` (`execute(String, S)`).
    pub fn execute_input(&self, input: &str, source: S) -> Result<i32, CommandSyntaxError> {
        self.execute(&self.parse(input, source))
    }

    /// Parses from the reader's cursor and executes (`execute(StringReader, S)`).
    pub fn execute_reader(
        &self,
        reader: &StringReader,
        source: S,
    ) -> Result<i32, CommandSyntaxError> {
        self.execute(&self.parse_reader(reader, source))
    }

    /// Executes a parse result (`execute(ParseResults)`).
    ///
    /// If input remains: the single recorded error, else "Unknown command" (nothing parsed)
    /// or "Incorrect argument for command", at the stopping point. A parse that does not end
    /// on an executable node fails with "Unknown command". Otherwise the context chain runs
    /// (see [`ContextChain::execute_all`]); the result consumer hears about every command.
    pub fn execute(&self, parse: &ParseResults<S>) -> Result<i32, CommandSyntaxError> {
        if parse.reader.can_read() {
            if let [(_, error)] = parse.exceptions.as_slice() {
                return Err(error.clone());
            }
            return Err(if parse.context.range().is_empty() {
                built_in::dispatcher_unknown_command()
            } else {
                built_in::dispatcher_unknown_argument()
            }
            .with_context(&parse.reader));
        }
        let original = parse.context.build(parse.reader.string());
        let consumer = |context: &CommandContext<S>, success: bool, result: i32| {
            if let Some(consumer) = &self.consumer {
                consumer(context, success, result);
            }
        };
        let Some(chain) = ContextChain::try_flatten(&original) else {
            consumer(&original, false, 0);
            return Err(built_in::dispatcher_unknown_command().with_context(&parse.reader));
        };
        chain.execute_all(original.source().clone(), &consumer)
    }
}

impl<S: Clone + 'static> CommandDispatcher<S> {
    /// Suggestions at the end of the parsed input (`getCompletionSuggestions(parse)`).
    pub fn completion_suggestions(&self, parse: &ParseResults<S>) -> Suggestions {
        self.completion_suggestions_at(parse, parse.reader.total_length())
    }

    /// Suggestions at `cursor` (UTF-16 units) of the parsed input
    /// (`getCompletionSuggestions(parse, cursor)`).
    ///
    /// Every child of the node before the cursor is asked, without checking requirements
    /// (vanilla behaviour); provider errors count as no suggestions. Computed synchronously.
    /// Where Brigadier throws (a cursor before the parse start, or past the input) this
    /// returns no suggestions / clamps the cursor to the input length.
    pub fn completion_suggestions_at(&self, parse: &ParseResults<S>, cursor: usize) -> Suggestions {
        let units = parse.reader.units();
        let cursor = cursor.min(units.len());
        let Some(before) = parse.context.find_suggestion_context(cursor) else {
            return Suggestions::empty();
        };
        let start = before.start_pos.min(cursor);
        let full_input = parse.reader.string();
        let truncated = java::utf16_substring(units, 0, cursor);
        let truncated_lower = java::to_lower_case_root(&truncated);
        let context = before.context.build(&truncated);
        let suggestions: Vec<Suggestions> = self
            .tree
            .node(before.parent)
            .children()
            .iter()
            .map(|&child| {
                self.tree
                    .list_suggestions(
                        child,
                        &context,
                        SuggestionsBuilder::with_lower_case(&truncated, &truncated_lower, start),
                    )
                    .unwrap_or_default()
            })
            .collect();
        Suggestions::merge(full_input, suggestions)
    }
}
