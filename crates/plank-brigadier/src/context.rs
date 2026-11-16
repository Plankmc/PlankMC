// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Parse and execution contexts: [`CommandContextBuilder`] (filled while parsing),
//! [`CommandContext`] (what commands see), [`ContextChain`] (the flattened redirect stages)
//! and the parsed pieces ([`ParsedArgument`], [`ParsedCommandNode`]).

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::arguments::ArgumentValue;
use crate::error::{CommandSyntaxError, ErrorType};
use crate::range::StringRange;
use crate::tree::{Command, CommandTree, NodeId, RedirectModifier};

/// Receives the outcome of every command run (`ResultConsumer<S>`): the context, whether it
/// succeeded, and its result.
pub type ResultConsumer<S> = Arc<dyn Fn(&CommandContext<S>, bool, i32) + Send + Sync>;

/// A parsed argument: its range and value (`ParsedArgument<S, T>`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedArgument {
    range: StringRange,
    result: ArgumentValue,
}

impl ParsedArgument {
    /// An argument spanning `[start, end)` with `result`.
    pub fn new(start: usize, end: usize, result: ArgumentValue) -> Self {
        Self {
            range: StringRange::between(start, end),
            result,
        }
    }

    /// Wraps a plain value.
    pub fn of<T: Any + fmt::Debug + Send + Sync + PartialEq>(
        start: usize,
        end: usize,
        result: T,
    ) -> Self {
        Self::new(start, end, ArgumentValue::new(result))
    }

    /// Where the argument is in the input.
    pub fn range(&self) -> StringRange {
        self.range
    }

    /// The parsed value.
    pub fn result(&self) -> &ArgumentValue {
        &self.result
    }
}

/// A node matched while parsing and the range it covered (`ParsedCommandNode<S>`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ParsedCommandNode {
    node: NodeId,
    range: StringRange,
}

impl ParsedCommandNode {
    /// A matched node.
    pub fn new(node: NodeId, range: StringRange) -> Self {
        Self { node, range }
    }

    /// The node.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// The range of input it matched.
    pub fn range(&self) -> StringRange {
        self.range
    }
}

/// Reading an argument from a context failed (Java throws `IllegalArgumentException`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ArgumentError {
    /// No argument has this name.
    NotFound {
        /// The requested name.
        name: String,
    },
    /// The argument holds a different type.
    WrongType {
        /// The requested name.
        name: String,
        /// The type stored.
        found: &'static str,
        /// The type requested.
        expected: &'static str,
    },
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { name } => {
                write!(f, "No such argument '{name}' exists on this command")
            }
            Self::WrongType {
                name,
                found,
                expected,
            } => write!(f, "Argument '{name}' is defined as {found}, not {expected}"),
        }
    }
}

impl std::error::Error for ArgumentError {}

/// The [`ErrorType::Custom`] id of a [`CommandSyntaxError`] converted from an
/// [`ArgumentError`] (a programming error in a command, surfaced as a command failure).
pub const ARGUMENT_ERROR_ID: &str = "brigadier.argument";

impl From<ArgumentError> for CommandSyntaxError {
    fn from(error: ArgumentError) -> Self {
        CommandSyntaxError::new(ErrorType::Custom(ARGUMENT_ERROR_ID), error.to_string())
    }
}

/// Puts `argument` under `name`, replacing an existing one in place (a `LinkedHashMap` put).
fn put_argument(
    arguments: &mut Vec<(String, ParsedArgument)>,
    name: String,
    argument: ParsedArgument,
) {
    match arguments.iter_mut().find(|(existing, _)| *existing == name) {
        Some(slot) => slot.1 = argument,
        None => arguments.push((name, argument)),
    }
}

struct ContextData<S> {
    input: Arc<str>,
    arguments: Vec<(String, ParsedArgument)>,
    command: Option<Command<S>>,
    root_node: NodeId,
    nodes: Vec<ParsedCommandNode>,
    range: StringRange,
    child: Option<CommandContext<S>>,
    modifier: Option<RedirectModifier<S>>,
    forks: bool,
}

/// What a command sees when it runs (`CommandContext<S>`): the source, the input, the parsed
/// arguments and nodes, and the redirect child. Cloning and [`copy_for`](Self::copy_for) are
/// cheap (everything but the source is shared).
pub struct CommandContext<S> {
    source: S,
    data: Arc<ContextData<S>>,
}

impl<S: Clone> Clone for CommandContext<S> {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            data: Arc::clone(&self.data),
        }
    }
}

impl<S> CommandContext<S> {
    /// The same context with another source (`copyFor`).
    #[must_use]
    pub fn copy_for(&self, source: S) -> Self {
        Self {
            source,
            data: Arc::clone(&self.data),
        }
    }

    /// The context of the redirect target, if parsing continued through a redirect
    /// (`getChild()`).
    pub fn child(&self) -> Option<&CommandContext<S>> {
        self.data.child.as_ref()
    }

    /// The deepest child (`getLastChild()`).
    pub fn last_child(&self) -> &CommandContext<S> {
        let mut result = self;
        while let Some(child) = result.child() {
            result = child;
        }
        result
    }

    /// The command to run, if parsing ended on an executable node (`getCommand()`).
    pub fn command(&self) -> Option<&Command<S>> {
        self.data.command.as_ref()
    }

    /// The command source (`getSource()`).
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The value of argument `name` as `T` (`getArgument(name, clazz)`).
    pub fn argument<T: Any>(&self, name: &str) -> Result<&T, ArgumentError> {
        let argument = self
            .parsed_argument(name)
            .ok_or_else(|| ArgumentError::NotFound {
                name: name.to_owned(),
            })?;
        argument
            .result()
            .downcast_ref::<T>()
            .ok_or_else(|| ArgumentError::WrongType {
                name: name.to_owned(),
                found: argument.result().type_name(),
                expected: std::any::type_name::<T>(),
            })
    }

    /// The parsed argument `name`, if any.
    pub fn parsed_argument(&self, name: &str) -> Option<&ParsedArgument> {
        self.data
            .arguments
            .iter()
            .find(|(existing, _)| existing == name)
            .map(|(_, argument)| argument)
    }

    /// All parsed arguments in parse order.
    pub fn arguments(&self) -> &[(String, ParsedArgument)] {
        &self.data.arguments
    }

    /// The redirect modifier of the last parsed node (`getRedirectModifier()`).
    pub fn redirect_modifier(&self) -> Option<&RedirectModifier<S>> {
        self.data.modifier.as_ref()
    }

    /// The range of input this context covers (`getRange()`).
    pub fn range(&self) -> StringRange {
        self.data.range
    }

    /// The whole input (`getInput()`).
    pub fn input(&self) -> &str {
        &self.data.input
    }

    /// The node parsing started from (`getRootNode()`).
    pub fn root_node(&self) -> NodeId {
        self.data.root_node
    }

    /// The parsed nodes in order (`getNodes()`).
    pub fn nodes(&self) -> &[ParsedCommandNode] {
        &self.data.nodes
    }

    /// Whether any node was parsed (`hasNodes()`).
    pub fn has_nodes(&self) -> bool {
        !self.data.nodes.is_empty()
    }

    /// Whether the last parsed node forks (`isForked()`).
    pub fn is_forked(&self) -> bool {
        self.data.forks
    }
}

impl<S: PartialEq> PartialEq for CommandContext<S> {
    /// Brigadier's `equals`: arguments (as a map), root node, nodes, command object, source and
    /// child. Nodes compare by id.
    fn eq(&self, other: &Self) -> bool {
        let a = &*self.data;
        let b = &*other.data;
        let same_command = match (&a.command, &b.command) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y),
            _ => false,
        };
        a.arguments.len() == b.arguments.len()
            && a.arguments
                .iter()
                .all(|(name, argument)| other.parsed_argument(name) == Some(argument))
            && a.root_node == b.root_node
            && a.nodes == b.nodes
            && same_command
            && self.source == other.source
            && a.child == b.child
    }
}

impl<S: fmt::Debug> fmt::Debug for CommandContext<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandContext")
            .field("source", &self.source)
            .field("input", &self.data.input)
            .field("arguments", &self.data.arguments)
            .field("has_command", &self.data.command.is_some())
            .field("root_node", &self.data.root_node)
            .field("nodes", &self.data.nodes)
            .field("range", &self.data.range)
            .field("child", &self.data.child)
            .field("forks", &self.data.forks)
            .finish_non_exhaustive()
    }
}

/// The context being filled while parsing (`CommandContextBuilder<S>`).
pub struct CommandContextBuilder<S> {
    arguments: Vec<(String, ParsedArgument)>,
    root_node: NodeId,
    nodes: Vec<ParsedCommandNode>,
    source: S,
    command: Option<Command<S>>,
    child: Option<Box<CommandContextBuilder<S>>>,
    range: StringRange,
    modifier: Option<RedirectModifier<S>>,
    forks: bool,
}

impl<S: Clone> Clone for CommandContextBuilder<S> {
    fn clone(&self) -> Self {
        Self {
            arguments: self.arguments.clone(),
            root_node: self.root_node,
            nodes: self.nodes.clone(),
            source: self.source.clone(),
            command: self.command.clone(),
            child: self.child.clone(),
            range: self.range,
            modifier: self.modifier.clone(),
            forks: self.forks,
        }
    }
}

impl<S: 'static> CommandContextBuilder<S> {
    /// An empty context for parsing from `root_node` at `start`.
    pub fn new(source: S, root_node: NodeId, start: usize) -> Self {
        Self {
            arguments: Vec::new(),
            root_node,
            nodes: Vec::new(),
            source,
            command: None,
            child: None,
            range: StringRange::at(start),
            modifier: None,
            forks: false,
        }
    }

    /// Replaces the source (`withSource`).
    pub fn with_source(&mut self, source: S) -> &mut Self {
        self.source = source;
        self
    }

    /// The source (`getSource()`).
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The node parsing started from (`getRootNode()`).
    pub fn root_node(&self) -> NodeId {
        self.root_node
    }

    /// Records a parsed argument (`withArgument`).
    pub fn with_argument(
        &mut self,
        name: impl Into<String>,
        argument: ParsedArgument,
    ) -> &mut Self {
        put_argument(&mut self.arguments, name.into(), argument);
        self
    }

    /// The parsed arguments in order (`getArguments()`).
    pub fn arguments(&self) -> &[(String, ParsedArgument)] {
        &self.arguments
    }

    /// The parsed argument `name`, if any.
    pub fn argument(&self, name: &str) -> Option<&ParsedArgument> {
        self.arguments
            .iter()
            .find(|(existing, _)| existing == name)
            .map(|(_, argument)| argument)
    }

    /// Sets the command (`withCommand`).
    pub fn with_command(&mut self, command: Option<Command<S>>) -> &mut Self {
        self.command = command;
        self
    }

    /// Records a parsed node, widens the range and takes the node's redirect modifier and fork
    /// flag (`withNode`).
    pub fn with_node(
        &mut self,
        tree: &CommandTree<S>,
        node: NodeId,
        range: StringRange,
    ) -> &mut Self {
        self.nodes.push(ParsedCommandNode::new(node, range));
        self.range = StringRange::encompassing(self.range, range);
        let node = tree.node(node);
        self.modifier = node.redirect_modifier().cloned();
        self.forks = node.is_fork();
        self
    }

    /// Links the context of a redirect target (`withChild`).
    pub fn with_child(&mut self, child: CommandContextBuilder<S>) -> &mut Self {
        self.child = Some(Box::new(child));
        self
    }

    /// The redirect child (`getChild()`).
    pub fn child(&self) -> Option<&CommandContextBuilder<S>> {
        self.child.as_deref()
    }

    /// The deepest child (`getLastChild()`).
    pub fn last_child(&self) -> &CommandContextBuilder<S> {
        let mut result = self;
        while let Some(child) = result.child() {
            result = child;
        }
        result
    }

    /// The command (`getCommand()`).
    pub fn command(&self) -> Option<&Command<S>> {
        self.command.as_ref()
    }

    /// The parsed nodes (`getNodes()`).
    pub fn nodes(&self) -> &[ParsedCommandNode] {
        &self.nodes
    }

    /// The range parsed so far (`getRange()`).
    pub fn range(&self) -> StringRange {
        self.range
    }

    /// The node whose children should be asked for suggestions at `cursor`, and where those
    /// suggestions start (`findSuggestionContext`). `None` where Brigadier throws
    /// `IllegalStateException` (a cursor before this context's start).
    pub fn find_suggestion_context(&self, cursor: usize) -> Option<SuggestionContext<'_, S>> {
        if self.range.start() > cursor {
            return None;
        }
        if self.range.end() < cursor {
            if let Some(child) = &self.child {
                return child.find_suggestion_context(cursor);
            }
            return Some(match self.nodes.last() {
                Some(last) => SuggestionContext {
                    context: self,
                    parent: last.node(),
                    start_pos: last.range().end() + 1,
                },
                None => SuggestionContext {
                    context: self,
                    parent: self.root_node,
                    start_pos: self.range.start(),
                },
            });
        }
        let mut previous = self.root_node;
        for node in &self.nodes {
            let range = node.range();
            if range.start() <= cursor && cursor <= range.end() {
                return Some(SuggestionContext {
                    context: self,
                    parent: previous,
                    start_pos: range.start(),
                });
            }
            previous = node.node();
        }
        Some(SuggestionContext {
            context: self,
            parent: previous,
            start_pos: self.range.start(),
        })
    }
}

impl<S: Clone> CommandContextBuilder<S> {
    /// A copy of this builder for trying another branch (`copy()`; like Brigadier it does not
    /// copy the redirect modifier, which the next parsed node sets).
    #[must_use]
    pub fn copy(&self) -> Self {
        Self {
            arguments: self.arguments.clone(),
            root_node: self.root_node,
            nodes: self.nodes.clone(),
            source: self.source.clone(),
            command: self.command.clone(),
            child: self.child.clone(),
            range: self.range,
            modifier: None,
            forks: self.forks,
        }
    }

    /// The finished context for `input` (`build(input)`).
    pub fn build(&self, input: &str) -> CommandContext<S> {
        self.build_shared(&Arc::from(input))
    }

    fn build_shared(&self, input: &Arc<str>) -> CommandContext<S> {
        CommandContext {
            source: self.source.clone(),
            data: Arc::new(ContextData {
                input: Arc::clone(input),
                arguments: self.arguments.clone(),
                command: self.command.clone(),
                root_node: self.root_node,
                nodes: self.nodes.clone(),
                range: self.range,
                child: self.child.as_ref().map(|child| child.build_shared(input)),
                modifier: self.modifier.clone(),
                forks: self.forks,
            }),
        }
    }
}

impl<S: fmt::Debug> fmt::Debug for CommandContextBuilder<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandContextBuilder")
            .field("source", &self.source)
            .field("arguments", &self.arguments)
            .field("has_command", &self.command.is_some())
            .field("root_node", &self.root_node)
            .field("nodes", &self.nodes)
            .field("range", &self.range)
            .field("child", &self.child)
            .field("forks", &self.forks)
            .finish_non_exhaustive()
    }
}

/// Where suggestions are computed (`SuggestionContext<S>`).
pub struct SuggestionContext<'a, S> {
    /// The context builder covering the cursor.
    pub context: &'a CommandContextBuilder<S>,
    /// The node whose children are asked for suggestions.
    pub parent: NodeId,
    /// Where the suggestions start, in UTF-16 units.
    pub start_pos: usize,
}

/// Whether a [`ContextChain`] still has redirect stages to run (`ContextChain.Stage`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage {
    /// Redirect modifiers remain.
    Modify,
    /// Only the executable command remains.
    Execute,
}

/// A parsed command flattened into its redirect stages and the final command
/// (`ContextChain<S>`). Vanilla executes chains stage by stage; [`execute_all`](Self::execute_all)
/// runs them the way Brigadier's own `execute` does.
pub struct ContextChain<S> {
    modifiers: Vec<CommandContext<S>>,
    executable: CommandContext<S>,
    command: Command<S>,
}

impl<S: Clone> Clone for ContextChain<S> {
    fn clone(&self) -> Self {
        Self {
            modifiers: self.modifiers.clone(),
            executable: self.executable.clone(),
            command: Arc::clone(&self.command),
        }
    }
}

impl<S: fmt::Debug> fmt::Debug for ContextChain<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextChain")
            .field("modifiers", &self.modifiers)
            .field("executable", &self.executable)
            .finish_non_exhaustive()
    }
}

impl<S: Clone> ContextChain<S> {
    /// A chain of `modifiers` ending at `executable`; `None` if `executable` has no command
    /// (Brigadier throws `IllegalArgumentException`).
    pub fn new(modifiers: Vec<CommandContext<S>>, executable: CommandContext<S>) -> Option<Self> {
        let command = Arc::clone(executable.command()?);
        Some(Self {
            modifiers,
            executable,
            command,
        })
    }

    /// Flattens a context and its redirect children; `None` if the last one has no command
    /// (`tryFlatten`).
    pub fn try_flatten(root: &CommandContext<S>) -> Option<Self> {
        let mut modifiers = Vec::new();
        let mut current = root;
        while let Some(child) = current.child() {
            modifiers.push(current.clone());
            current = child;
        }
        Self::new(modifiers, current.clone())
    }

    /// Runs one redirect stage for one source (`runModifier`): the sources to continue with.
    /// A failing modifier is reported to `consumer`; in forked mode it yields no sources
    /// instead of failing.
    pub fn run_modifier(
        modifier: &CommandContext<S>,
        source: S,
        consumer: &dyn Fn(&CommandContext<S>, bool, i32),
        forked_mode: bool,
    ) -> Result<Vec<S>, CommandSyntaxError> {
        let Some(source_modifier) = modifier.redirect_modifier() else {
            return Ok(vec![source]);
        };
        let context = modifier.copy_for(source);
        match source_modifier(&context) {
            Ok(sources) => Ok(sources),
            Err(error) => {
                consumer(&context, false, 0);
                if forked_mode {
                    Ok(Vec::new())
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Runs `command` for one source (`runExecutable`), reporting to `consumer`. In forked
    /// mode the result is 1 for success and 0 for failure, and failures do not propagate.
    pub fn run_executable(
        executable: &CommandContext<S>,
        command: &Command<S>,
        source: S,
        consumer: &dyn Fn(&CommandContext<S>, bool, i32),
        forked_mode: bool,
    ) -> Result<i32, CommandSyntaxError> {
        let context = executable.copy_for(source);
        match command(&context) {
            Ok(result) => {
                consumer(&context, true, result);
                Ok(if forked_mode { 1 } else { result })
            }
            Err(error) => {
                consumer(&context, false, 0);
                if forked_mode { Ok(0) } else { Err(error) }
            }
        }
    }

    /// Runs every stage for `source` and sums the results (`executeAll`). Once a forking
    /// stage has been passed, failures are swallowed and the result counts successes. If a
    /// stage yields no sources the result is 0.
    pub fn execute_all(
        &self,
        source: S,
        consumer: &dyn Fn(&CommandContext<S>, bool, i32),
    ) -> Result<i32, CommandSyntaxError> {
        if self.modifiers.is_empty() {
            return Self::run_executable(&self.executable, &self.command, source, consumer, false);
        }
        let mut forked_mode = false;
        let mut current_sources = vec![source];
        for modifier in &self.modifiers {
            forked_mode |= modifier.is_forked();
            let mut next_sources = Vec::new();
            for source in current_sources {
                next_sources.extend(Self::run_modifier(modifier, source, consumer, forked_mode)?);
            }
            if next_sources.is_empty() {
                return Ok(0);
            }
            current_sources = next_sources;
        }
        let mut result = 0i32;
        for source in current_sources {
            result = result.wrapping_add(Self::run_executable(
                &self.executable,
                &self.command,
                source,
                consumer,
                forked_mode,
            )?);
        }
        Ok(result)
    }

    /// [`Stage::Execute`] when no modifiers remain (`getStage()`).
    pub fn stage(&self) -> Stage {
        if self.modifiers.is_empty() {
            Stage::Execute
        } else {
            Stage::Modify
        }
    }

    /// The context of the current stage (`getTopContext()`).
    pub fn top_context(&self) -> &CommandContext<S> {
        self.modifiers.first().unwrap_or(&self.executable)
    }

    /// The chain without its first stage; `None` at the execute stage (`nextStage()`).
    pub fn next_stage(&self) -> Option<Self> {
        if self.modifiers.is_empty() {
            return None;
        }
        Some(Self {
            modifiers: self.modifiers[1..].to_vec(),
            executable: self.executable.clone(),
            command: Arc::clone(&self.command),
        })
    }

    /// The command run at the execute stage.
    pub fn command(&self) -> &Command<S> {
        &self.command
    }

    /// The executable context.
    pub fn executable(&self) -> &CommandContext<S> {
        &self.executable
    }
}
