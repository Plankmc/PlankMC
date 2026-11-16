// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! The command tree: an arena of [`CommandNode`]s addressed by [`NodeId`].
//!
//! Brigadier links nodes by reference; here they live in a [`CommandTree`] and refer to each
//! other (children, redirect targets) by id, which makes redirect cycles such as
//! `execute ... run` back to the root trivial. A node can be the child of several parents, as
//! in Brigadier.
//!
//! Each node keeps its children in insertion order plus a literal lookup map (Brigadier's three
//! `LinkedHashMap`s). Adding a child whose name already exists **merges** it into the existing
//! child: the new command (if any) replaces the old one and the new node's children are added
//! recursively; the new node's requirement and redirect are ignored.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::arguments::{ArgumentType, argument_types_equal};
use crate::builder::{ArgumentBuilder, BuilderChild, BuilderKind};
use crate::context::{CommandContext, CommandContextBuilder, ParsedArgument};
use crate::error::{CommandSyntaxError, built_in};
use crate::java;
use crate::range::StringRange;
use crate::reader::{ARGUMENT_SEPARATOR, StringReader};
use crate::suggestion::{Suggestions, SuggestionsBuilder};

/// A command source that has a permission level (vanilla op levels 0-4).
pub trait Source {
    /// The source's permission level, checked by [`Requirement::Level`].
    fn permission_level(&self) -> u8;
}

/// What runs when a command is executed (`Command<S>`); the result is the command's numeric
/// result.
pub type Command<S> =
    Arc<dyn Fn(&CommandContext<S>) -> Result<i32, CommandSyntaxError> + Send + Sync>;

/// Computes the sources a redirect continues with (`RedirectModifier<S>`).
pub type RedirectModifier<S> =
    Arc<dyn Fn(&CommandContext<S>) -> Result<Vec<S>, CommandSyntaxError> + Send + Sync>;

/// Custom suggestions for an argument node (`SuggestionProvider<S>`), computed synchronously.
pub type SuggestionProvider<S> = Arc<
    dyn Fn(&CommandContext<S>, SuggestionsBuilder) -> Result<Suggestions, CommandSyntaxError>
        + Send
        + Sync,
>;

/// Who may use a node, as data (Brigadier's `Predicate<S>`).
pub enum Requirement<S> {
    /// Everyone (Brigadier's default).
    Always,
    /// Sources whose [`Source::permission_level`] is at least this level.
    Level(u8),
    /// An arbitrary predicate.
    Custom(Arc<dyn Fn(&S) -> bool + Send + Sync>),
}

impl<S> Requirement<S> {
    /// A requirement from a predicate.
    pub fn custom(predicate: impl Fn(&S) -> bool + Send + Sync + 'static) -> Self {
        Self::Custom(Arc::new(predicate))
    }

    /// The `restricted` flag of the `commands` packet: whether the requirement fails at
    /// permission level 0. `Custom` predicates cannot be evaluated without a source and count
    /// as unrestricted (as Paper does for its non-level predicates).
    pub fn is_restricted(&self) -> bool {
        match self {
            Self::Level(level) => *level > 0,
            Self::Always | Self::Custom(_) => false,
        }
    }

    /// The level of a [`Requirement::Level`].
    pub fn level(&self) -> Option<u8> {
        match self {
            Self::Level(level) => Some(*level),
            Self::Always | Self::Custom(_) => None,
        }
    }
}

impl<S: Source> Requirement<S> {
    /// Whether `source` satisfies the requirement.
    pub fn test(&self, source: &S) -> bool {
        match self {
            Self::Always => true,
            Self::Level(level) => source.permission_level() >= *level,
            Self::Custom(predicate) => predicate(source),
        }
    }
}

// A derive would require `S: Default`.
#[allow(clippy::derivable_impls)]
impl<S> Default for Requirement<S> {
    fn default() -> Self {
        Self::Always
    }
}

impl<S> Clone for Requirement<S> {
    fn clone(&self) -> Self {
        match self {
            Self::Always => Self::Always,
            Self::Level(level) => Self::Level(*level),
            Self::Custom(predicate) => Self::Custom(Arc::clone(predicate)),
        }
    }
}

impl<S> PartialEq for Requirement<S> {
    /// Same variant and level; custom predicates are equal only if they are the same `Arc`.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Always, Self::Always) => true,
            (Self::Level(a), Self::Level(b)) => a == b,
            (Self::Custom(a), Self::Custom(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl<S> fmt::Debug for Requirement<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Always => f.write_str("Always"),
            Self::Level(level) => write!(f, "Level({level})"),
            Self::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

/// Index of a node in its [`CommandTree`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(usize);

impl NodeId {
    /// The node's index in the tree's arena (the root is 0).
    pub fn index(self) -> usize {
        self.0
    }
}

/// A literal node's text (`LiteralCommandNode`).
#[derive(Clone, Debug)]
pub struct LiteralNode {
    literal: String,
    lower_case: String,
    units: Box<[u16]>,
}

impl LiteralNode {
    /// The literal text.
    pub fn literal(&self) -> &str {
        &self.literal
    }
}

/// An argument node's parser (`ArgumentCommandNode`).
pub struct ArgumentNode<S> {
    name: String,
    argument_type: Arc<dyn ArgumentType<S>>,
    custom_suggestions: Option<SuggestionProvider<S>>,
}

impl<S> ArgumentNode<S> {
    /// The argument's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The argument's parser.
    pub fn argument_type(&self) -> &Arc<dyn ArgumentType<S>> {
        &self.argument_type
    }

    /// The custom suggestion provider, if any.
    pub fn custom_suggestions(&self) -> Option<&SuggestionProvider<S>> {
        self.custom_suggestions.as_ref()
    }
}

/// The three node kinds.
pub enum NodeKind<S> {
    /// The tree's root (`RootCommandNode`): name and usage `""`, never valid input.
    Root,
    /// A fixed word (`LiteralCommandNode`).
    Literal(LiteralNode),
    /// A parsed argument (`ArgumentCommandNode`).
    Argument(ArgumentNode<S>),
}

/// A node of the command tree (`CommandNode<S>`).
pub struct CommandNode<S> {
    kind: NodeKind<S>,
    children: Vec<NodeId>,
    child_index: HashMap<String, NodeId>,
    literals: HashMap<Box<[u16]>, NodeId>,
    arguments: Vec<NodeId>,
    requirement: Requirement<S>,
    redirect: Option<NodeId>,
    modifier: Option<RedirectModifier<S>>,
    forks: bool,
    command: Option<Command<S>>,
}

impl<S: 'static> CommandNode<S> {
    fn new(
        kind: NodeKind<S>,
        requirement: Requirement<S>,
        redirect: Option<NodeId>,
        modifier: Option<RedirectModifier<S>>,
        forks: bool,
        command: Option<Command<S>>,
    ) -> Self {
        Self {
            kind,
            children: Vec::new(),
            child_index: HashMap::new(),
            literals: HashMap::new(),
            arguments: Vec::new(),
            requirement,
            redirect,
            modifier,
            forks,
            command,
        }
    }

    /// The node's kind and kind-specific data.
    pub fn kind(&self) -> &NodeKind<S> {
        &self.kind
    }

    /// The name: `""` for the root, the literal, or the argument name (`getName()`).
    pub fn name(&self) -> &str {
        match &self.kind {
            NodeKind::Root => "",
            NodeKind::Literal(literal) => &literal.literal,
            NodeKind::Argument(argument) => &argument.name,
        }
    }

    /// The usage text: `""`, the literal, or `<name>` (`getUsageText()`).
    pub fn usage_text(&self) -> String {
        match &self.kind {
            NodeKind::Root => String::new(),
            NodeKind::Literal(literal) => literal.literal.clone(),
            NodeKind::Argument(argument) => format!("<{}>", argument.name),
        }
    }

    /// Whether this is the root.
    pub fn is_root(&self) -> bool {
        matches!(self.kind, NodeKind::Root)
    }

    /// The literal text of a literal node.
    pub fn literal(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Literal(literal) => Some(&literal.literal),
            NodeKind::Root | NodeKind::Argument(_) => None,
        }
    }

    /// The parser of an argument node.
    pub fn argument_type(&self) -> Option<&Arc<dyn ArgumentType<S>>> {
        match &self.kind {
            NodeKind::Argument(argument) => Some(&argument.argument_type),
            NodeKind::Root | NodeKind::Literal(_) => None,
        }
    }

    /// The custom suggestion provider of an argument node.
    pub fn custom_suggestions(&self) -> Option<&SuggestionProvider<S>> {
        match &self.kind {
            NodeKind::Argument(argument) => argument.custom_suggestions.as_ref(),
            NodeKind::Root | NodeKind::Literal(_) => None,
        }
    }

    /// The children in insertion order (`getChildren()`).
    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// The child with this name (`getChild(name)`).
    pub fn child(&self, name: &str) -> Option<NodeId> {
        self.child_index.get(name).copied()
    }

    /// Who may use the node (`getRequirement()`).
    pub fn requirement(&self) -> &Requirement<S> {
        &self.requirement
    }

    /// The redirect target (`getRedirect()`).
    pub fn redirect(&self) -> Option<NodeId> {
        self.redirect
    }

    /// The redirect modifier (`getRedirectModifier()`).
    pub fn redirect_modifier(&self) -> Option<&RedirectModifier<S>> {
        self.modifier.as_ref()
    }

    /// Whether the redirect forks (`isFork()`).
    pub fn is_fork(&self) -> bool {
        self.forks
    }

    /// The command run when parsing ends at this node (`getCommand()`).
    pub fn command(&self) -> Option<&Command<S>> {
        self.command.as_ref()
    }

    /// Example inputs (`getExamples()`).
    pub fn examples(&self) -> Vec<String> {
        match &self.kind {
            NodeKind::Root => Vec::new(),
            NodeKind::Literal(literal) => vec![literal.literal.clone()],
            NodeKind::Argument(argument) => argument.argument_type.examples(),
        }
    }

    /// Whether `input` is valid for this node on its own (`isValidInput`).
    pub fn is_valid_input(&self, input: &str) -> bool {
        match &self.kind {
            NodeKind::Root => false,
            NodeKind::Literal(literal) => {
                parse_literal(literal, &mut StringReader::new(input)).is_some()
            }
            NodeKind::Argument(argument) => {
                let mut reader = StringReader::new(input);
                argument.argument_type.parse(&mut reader).is_ok()
                    && (!reader.can_read() || reader.peek() == ARGUMENT_SEPARATOR)
            }
        }
    }
}

impl<S: Source + 'static> CommandNode<S> {
    /// Whether `source` may use this node (`canUse(source)`).
    pub fn can_use(&self, source: &S) -> bool {
        self.requirement.test(source)
    }
}

impl<S> fmt::Debug for CommandNode<S> {
    /// Brigadier's `toString`: `<root>`, `<literal foo>` or `<argument name:type>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            NodeKind::Root => f.write_str("<root>"),
            NodeKind::Literal(literal) => write!(f, "<literal {}>", literal.literal),
            NodeKind::Argument(argument) => {
                write!(
                    f,
                    "<argument {}:{:?}>",
                    argument.name, argument.argument_type
                )
            }
        }
    }
}

/// Matches `literal` at the reader's cursor, followed by a separator or the end of input.
/// On success the cursor is after the literal and its end is returned.
fn parse_literal(literal: &LiteralNode, reader: &mut StringReader) -> Option<usize> {
    let start = reader.cursor();
    if reader.can_read_length(literal.units.len()) {
        let end = start + literal.units.len();
        if reader.units().get(start..end) == Some(&*literal.units) {
            reader.set_cursor(end);
            if !reader.can_read() || reader.peek() == ARGUMENT_SEPARATOR {
                return Some(end);
            }
            reader.set_cursor(start);
        }
    }
    None
}

/// Returned by [`CommandTree::add_child`] when the child is the root, which can never be a
/// child (Brigadier throws `UnsupportedOperationException`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CannotAddRoot;

impl fmt::Display for CannotAddRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cannot add a RootCommandNode as a child to any other CommandNode")
    }
}

impl std::error::Error for CannotAddRoot {}

/// The arena holding every node of one command tree. Node 0 is the root.
pub struct CommandTree<S> {
    nodes: Vec<CommandNode<S>>,
}

impl<S: 'static> Default for CommandTree<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: 'static> CommandTree<S> {
    /// A tree with only a root.
    pub fn new() -> Self {
        let root = CommandNode::new(NodeKind::Root, Requirement::Always, None, None, false, None);
        Self { nodes: vec![root] }
    }

    /// The root's id.
    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// Number of nodes in the arena (including detached ones).
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the arena holds only the root.
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// The node with this id.
    ///
    /// # Panics
    ///
    /// If `id` does not come from this tree.
    pub fn node(&self, id: NodeId) -> &CommandNode<S> {
        &self.nodes[id.0]
    }

    /// The node with this id, if it exists.
    pub fn get(&self, id: NodeId) -> Option<&CommandNode<S>> {
        self.nodes.get(id.0)
    }

    /// Builds `builder` (and its children) into new detached nodes and returns the new node
    /// (`builder.build()`). Attach it with [`add_child`](Self::add_child).
    pub fn build(&mut self, builder: ArgumentBuilder<S>) -> NodeId {
        let parts = builder.into_parts();
        let kind = match parts.kind {
            BuilderKind::Literal(literal) => NodeKind::Literal(LiteralNode {
                lower_case: java::to_lower_case_root(&literal),
                units: java::to_utf16(&literal).into_boxed_slice(),
                literal,
            }),
            BuilderKind::Argument {
                name,
                argument_type,
                suggestions,
            } => NodeKind::Argument(ArgumentNode {
                name,
                argument_type,
                custom_suggestions: suggestions,
            }),
        };
        let id = NodeId(self.nodes.len());
        self.nodes.push(CommandNode::new(
            kind,
            parts.requirement,
            parts.redirect,
            parts.modifier,
            parts.forks,
            parts.command,
        ));
        for child in parts.children {
            let child = match child {
                BuilderChild::Builder(builder) => self.build(builder),
                BuilderChild::Node(node) => node,
            };
            // A built node or an existing node: only the root is rejected, and the builder
            // API cannot produce a root.
            let _ = self.add_child(id, child);
        }
        id
    }

    /// Adds `child` under `parent`, merging into an existing child of the same name
    /// (`addChild`).
    pub fn add_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), CannotAddRoot> {
        if self.nodes[child.0].is_root() {
            return Err(CannotAddRoot);
        }
        let name = self.nodes[child.0].name().to_owned();
        if let Some(existing) = self.nodes[parent.0].child_index.get(&name).copied() {
            if existing == child {
                return Ok(());
            }
            // Merge onto the existing child.
            if let Some(command) = self.nodes[child.0].command.clone() {
                self.nodes[existing.0].command = Some(command);
            }
            let grandchildren = self.nodes[child.0].children.clone();
            for grandchild in grandchildren {
                self.add_child(existing, grandchild)?;
            }
        } else {
            let literal_units = match &self.nodes[child.0].kind {
                NodeKind::Literal(literal) => Some(literal.units.clone()),
                NodeKind::Root | NodeKind::Argument(_) => None,
            };
            let parent_node = &mut self.nodes[parent.0];
            parent_node.children.push(child);
            parent_node.child_index.insert(name, child);
            match literal_units {
                Some(units) => {
                    parent_node.literals.insert(units, child);
                }
                None => parent_node.arguments.push(child),
            }
        }
        Ok(())
    }

    /// Replaces a node's command (Brigadier merges commands this way when re-registering).
    pub fn set_command(&mut self, node: NodeId, command: Option<Command<S>>) {
        self.nodes[node.0].command = command;
    }

    /// The children worth trying at the reader's cursor (`getRelevantNodes`): if the node has
    /// literal children and the text up to the next space is exactly one of them, only that
    /// literal; otherwise all argument children in insertion order.
    pub fn relevant_nodes(&self, node: NodeId, reader: &StringReader) -> &[NodeId] {
        let node = &self.nodes[node.0];
        if !node.literals.is_empty() {
            let units = reader.units();
            let start = reader.cursor().min(units.len());
            let end = units[start..]
                .iter()
                .position(|&unit| unit == ARGUMENT_SEPARATOR)
                .map_or(units.len(), |offset| start + offset);
            if let Some(literal) = node.literals.get(&units[start..end]) {
                return std::slice::from_ref(literal);
            }
        }
        &node.arguments
    }

    /// Parses node `id` at the reader's cursor into `context` (`CommandNode.parse`).
    pub fn parse_node(
        &self,
        id: NodeId,
        reader: &mut StringReader,
        context: &mut CommandContextBuilder<S>,
    ) -> Result<(), CommandSyntaxError> {
        match &self.nodes[id.0].kind {
            NodeKind::Root => Ok(()),
            NodeKind::Literal(literal) => {
                let start = reader.cursor();
                match parse_literal(literal, reader) {
                    Some(end) => {
                        context.with_node(self, id, StringRange::between(start, end));
                        Ok(())
                    }
                    None => Err(built_in::literal_incorrect(&literal.literal).with_context(reader)),
                }
            }
            NodeKind::Argument(argument) => {
                let start = reader.cursor();
                let result = argument
                    .argument_type
                    .parse_with_source(reader, context.source())?;
                let parsed = ParsedArgument::new(start, reader.cursor(), result);
                let range = parsed.range();
                context.with_argument(argument.name.clone(), parsed);
                context.with_node(self, id, range);
                Ok(())
            }
        }
    }

    /// Suggestions node `id` offers (`listSuggestions`): a literal suggests itself when it
    /// starts with the lower-cased remaining input; an argument asks its custom provider or
    /// its type.
    pub fn list_suggestions(
        &self,
        id: NodeId,
        context: &CommandContext<S>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        match &self.nodes[id.0].kind {
            NodeKind::Root => Ok(Suggestions::empty()),
            NodeKind::Literal(literal) => {
                if literal
                    .lower_case
                    .starts_with(builder.remaining_lower_case())
                {
                    builder.suggest(literal.literal.clone());
                    Ok(builder.build())
                } else {
                    Ok(Suggestions::empty())
                }
            }
            NodeKind::Argument(argument) => match &argument.custom_suggestions {
                Some(provider) => provider(context, builder),
                None => argument.argument_type.list_suggestions(context, builder),
            },
        }
    }

    /// A builder reproducing node `id` without its children (`createBuilder`); `None` for the
    /// root (Brigadier throws).
    pub fn create_builder(&self, id: NodeId) -> Option<ArgumentBuilder<S>> {
        let node = &self.nodes[id.0];
        let builder = match &node.kind {
            NodeKind::Root => return None,
            NodeKind::Literal(literal) => ArgumentBuilder::literal(literal.literal.clone()),
            NodeKind::Argument(argument) => {
                let builder = ArgumentBuilder::argument_shared(
                    argument.name.clone(),
                    Arc::clone(&argument.argument_type),
                );
                match &argument.custom_suggestions {
                    Some(provider) => builder.suggests_shared(Arc::clone(provider)),
                    None => builder,
                }
            }
        };
        let builder = builder.requires(node.requirement.clone()).forward(
            node.redirect,
            node.modifier.clone(),
            node.forks,
        );
        Some(match &node.command {
            Some(command) => builder.executes_command(Arc::clone(command)),
            None => builder,
        })
    }

    /// Brigadier's `compareTo`: literals before arguments, then by name.
    pub fn compare_nodes(&self, a: NodeId, b: NodeId) -> Ordering {
        let a = &self.nodes[a.0];
        let b = &self.nodes[b.0];
        let a_literal = matches!(a.kind, NodeKind::Literal(_));
        let b_literal = matches!(b.kind, NodeKind::Literal(_));
        if a_literal == b_literal {
            java::compare_to(a.name(), b.name())
        } else if b_literal {
            Ordering::Greater
        } else {
            Ordering::Less
        }
    }

    /// Structural equality of two nodes of this tree (Brigadier's `equals`).
    pub fn nodes_equal(&self, a: NodeId, b: NodeId) -> bool {
        self.structurally_equal(a, self, b)
    }

    /// Structural equality of node `a` of this tree and node `b` of `other` (Brigadier's
    /// `equals`): same kind, same literal or same argument name and equal type, the same
    /// command object and equal children maps. Requirements and redirects are ignored.
    pub fn structurally_equal(&self, ours: NodeId, other: &CommandTree<S>, theirs: NodeId) -> bool {
        let mine = &self.nodes[ours.0];
        let other_node = &other.nodes[theirs.0];
        let same_kind = match (&mine.kind, &other_node.kind) {
            (NodeKind::Root, NodeKind::Root) => true,
            (NodeKind::Literal(left), NodeKind::Literal(right)) => left.literal == right.literal,
            (NodeKind::Argument(left), NodeKind::Argument(right)) => {
                left.name == right.name
                    && argument_types_equal(&*left.argument_type, &*right.argument_type)
            }
            _ => false,
        };
        let same_command = match (&mine.command, &other_node.command) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        };
        same_kind
            && same_command
            && mine.child_index.len() == other_node.child_index.len()
            && mine.child_index.iter().all(|(name, &child)| {
                other_node
                    .child_index
                    .get(name)
                    .is_some_and(|&their_child| self.structurally_equal(child, other, their_child))
            })
    }
}

impl<S> fmt::Debug for CommandTree<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandTree")
            .field("nodes", &self.nodes.len())
            .finish()
    }
}
