// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Fluent node builders (`LiteralArgumentBuilder` and `RequiredArgumentBuilder`).
//!
//! A builder is a plain value; [`CommandTree::build`](crate::CommandTree::build) or
//! [`CommandDispatcher::register`](crate::CommandDispatcher::register) turns it into nodes.
//! Children are merged by name when the node is built, exactly as Brigadier merges them when
//! they are added.

use std::sync::Arc;

use crate::arguments::ArgumentType;
use crate::context::CommandContext;
use crate::error::CommandSyntaxError;
use crate::suggestion::{Suggestions, SuggestionsBuilder};
use crate::tree::{Command, NodeId, RedirectModifier, Requirement, SuggestionProvider};

/// What node a builder produces.
pub enum BuilderKind<S> {
    /// A literal node.
    Literal(String),
    /// An argument node.
    Argument {
        /// The argument's name.
        name: String,
        /// The argument's parser.
        argument_type: Arc<dyn ArgumentType<S>>,
        /// Custom suggestions replacing the parser's.
        suggestions: Option<SuggestionProvider<S>>,
    },
}

/// A child added with [`ArgumentBuilder::then`] or [`ArgumentBuilder::then_node`].
pub enum BuilderChild<S> {
    /// A child builder, built together with its parent.
    Builder(ArgumentBuilder<S>),
    /// An existing node of the tree the parent is built into.
    Node(NodeId),
}

/// A literal or argument node under construction (`ArgumentBuilder`).
pub struct ArgumentBuilder<S> {
    kind: BuilderKind<S>,
    children: Vec<BuilderChild<S>>,
    command: Option<Command<S>>,
    requirement: Requirement<S>,
    target: Option<NodeId>,
    modifier: Option<RedirectModifier<S>>,
    forks: bool,
}

/// The parts of a builder, consumed by the tree.
pub(crate) struct BuilderParts<S> {
    pub(crate) kind: BuilderKind<S>,
    pub(crate) children: Vec<BuilderChild<S>>,
    pub(crate) command: Option<Command<S>>,
    pub(crate) requirement: Requirement<S>,
    pub(crate) redirect: Option<NodeId>,
    pub(crate) modifier: Option<RedirectModifier<S>>,
    pub(crate) forks: bool,
}

/// A literal builder (`LiteralArgumentBuilder.literal(name)`).
pub fn literal<S>(name: impl Into<String>) -> ArgumentBuilder<S> {
    ArgumentBuilder::literal(name)
}

/// An argument builder (`RequiredArgumentBuilder.argument(name, type)`).
pub fn argument<S, T: ArgumentType<S> + 'static>(
    name: impl Into<String>,
    argument_type: T,
) -> ArgumentBuilder<S> {
    ArgumentBuilder::argument_shared(name, Arc::new(argument_type))
}

impl<S> ArgumentBuilder<S> {
    fn with_kind(kind: BuilderKind<S>) -> Self {
        Self {
            kind,
            children: Vec::new(),
            command: None,
            requirement: Requirement::Always,
            target: None,
            modifier: None,
            forks: false,
        }
    }

    /// A literal builder.
    pub fn literal(name: impl Into<String>) -> Self {
        Self::with_kind(BuilderKind::Literal(name.into()))
    }

    /// An argument builder with a shared parser.
    pub fn argument_shared(
        name: impl Into<String>,
        argument_type: Arc<dyn ArgumentType<S>>,
    ) -> Self {
        Self::with_kind(BuilderKind::Argument {
            name: name.into(),
            argument_type,
            suggestions: None,
        })
    }

    /// Adds a child builder (`then(builder)`).
    ///
    /// # Panics
    ///
    /// If the builder redirects ("Cannot add children to a redirected node").
    #[must_use]
    pub fn then(mut self, child: ArgumentBuilder<S>) -> Self {
        assert!(
            self.target.is_none(),
            "Cannot add children to a redirected node"
        );
        self.children.push(BuilderChild::Builder(child));
        self
    }

    /// Adds an existing node of the target tree as a child (`then(node)`).
    ///
    /// # Panics
    ///
    /// If the builder redirects ("Cannot add children to a redirected node").
    #[must_use]
    pub fn then_node(mut self, child: NodeId) -> Self {
        assert!(
            self.target.is_none(),
            "Cannot add children to a redirected node"
        );
        self.children.push(BuilderChild::Node(child));
        self
    }

    /// The children added so far (`getArguments()`); same-name children are merged when the
    /// node is built.
    pub fn arguments(&self) -> &[BuilderChild<S>] {
        &self.children
    }

    /// Sets the command (`executes`).
    #[must_use]
    pub fn executes(
        self,
        command: impl Fn(&CommandContext<S>) -> Result<i32, CommandSyntaxError> + Send + Sync + 'static,
    ) -> Self {
        self.executes_command(Arc::new(command))
    }

    /// Sets a shared command object (`executes`).
    #[must_use]
    pub fn executes_command(mut self, command: Command<S>) -> Self {
        self.command = Some(command);
        self
    }

    /// The command (`getCommand()`).
    pub fn command(&self) -> Option<&Command<S>> {
        self.command.as_ref()
    }

    /// Sets who may use the node (`requires`).
    #[must_use]
    pub fn requires(mut self, requirement: Requirement<S>) -> Self {
        self.requirement = requirement;
        self
    }

    /// The requirement (`getRequirement()`).
    pub fn requirement(&self) -> &Requirement<S> {
        &self.requirement
    }

    /// Continues parsing at `target` with the same source (`redirect(target)`).
    ///
    /// # Panics
    ///
    /// If the builder already has children ("Cannot forward a node with children").
    #[must_use]
    pub fn redirect(self, target: NodeId) -> Self {
        self.forward(Some(target), None, false)
    }

    /// Continues at `target` with the source computed by `modifier`
    /// (`redirect(target, SingleRedirectModifier)`).
    ///
    /// # Panics
    ///
    /// If the builder already has children.
    #[must_use]
    pub fn redirect_with(
        self,
        target: NodeId,
        modifier: impl Fn(&CommandContext<S>) -> Result<S, CommandSyntaxError> + Send + Sync + 'static,
    ) -> Self {
        let modifier: RedirectModifier<S> =
            Arc::new(move |context: &CommandContext<S>| Ok(vec![modifier(context)?]));
        self.forward(Some(target), Some(modifier), false)
    }

    /// Continues at `target` once per source returned by `modifier`; failures of forked
    /// branches do not abort the command (`fork(target, modifier)`).
    ///
    /// # Panics
    ///
    /// If the builder already has children.
    #[must_use]
    pub fn fork(
        self,
        target: NodeId,
        modifier: impl Fn(&CommandContext<S>) -> Result<Vec<S>, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.forward(Some(target), Some(Arc::new(modifier)), true)
    }

    /// Sets redirect target, modifier and fork flag together (`forward`).
    ///
    /// # Panics
    ///
    /// If the builder already has children ("Cannot forward a node with children").
    #[must_use]
    pub fn forward(
        mut self,
        target: Option<NodeId>,
        modifier: Option<RedirectModifier<S>>,
        fork: bool,
    ) -> Self {
        assert!(
            self.children.is_empty(),
            "Cannot forward a node with children"
        );
        self.target = target;
        self.modifier = modifier;
        self.forks = fork;
        self
    }

    /// The redirect target (`getRedirect()`).
    pub fn redirect_target(&self) -> Option<NodeId> {
        self.target
    }

    /// The redirect modifier (`getRedirectModifier()`).
    pub fn redirect_modifier(&self) -> Option<&RedirectModifier<S>> {
        self.modifier.as_ref()
    }

    /// Whether the redirect forks (`isFork()`).
    pub fn is_fork(&self) -> bool {
        self.forks
    }

    /// Sets custom suggestions on an argument builder (`suggests`); ignored on literals,
    /// which have no such option in Brigadier.
    #[must_use]
    pub fn suggests(
        self,
        provider: impl Fn(
            &CommandContext<S>,
            SuggestionsBuilder,
        ) -> Result<Suggestions, CommandSyntaxError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.suggests_shared(Arc::new(provider))
    }

    /// Sets a shared suggestion provider on an argument builder; ignored on literals.
    #[must_use]
    pub fn suggests_shared(mut self, provider: SuggestionProvider<S>) -> Self {
        if let BuilderKind::Argument { suggestions, .. } = &mut self.kind {
            *suggestions = Some(provider);
        }
        self
    }

    /// The custom suggestion provider of an argument builder.
    pub fn suggestions_provider(&self) -> Option<&SuggestionProvider<S>> {
        match &self.kind {
            BuilderKind::Argument { suggestions, .. } => suggestions.as_ref(),
            BuilderKind::Literal(_) => None,
        }
    }

    /// What node this builds.
    pub fn kind(&self) -> &BuilderKind<S> {
        &self.kind
    }

    /// The literal or argument name (`getLiteral()` / `getName()`).
    pub fn name(&self) -> &str {
        match &self.kind {
            BuilderKind::Literal(literal) => literal,
            BuilderKind::Argument { name, .. } => name,
        }
    }

    /// The literal of a literal builder.
    pub fn literal_text(&self) -> Option<&str> {
        match &self.kind {
            BuilderKind::Literal(literal) => Some(literal),
            BuilderKind::Argument { .. } => None,
        }
    }

    /// The parser of an argument builder (`getType()`).
    pub fn argument_type(&self) -> Option<&Arc<dyn ArgumentType<S>>> {
        match &self.kind {
            BuilderKind::Argument { argument_type, .. } => Some(argument_type),
            BuilderKind::Literal(_) => None,
        }
    }

    pub(crate) fn into_parts(self) -> BuilderParts<S> {
        BuilderParts {
            kind: self.kind,
            children: self.children,
            command: self.command,
            requirement: self.requirement,
            redirect: self.target,
            modifier: self.modifier,
            forks: self.forks,
        }
    }
}
