// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! # plank-brigadier
//!
//! **Layer:** foundation (pure, no I/O, no internal dependencies).
//!
//! A faithful Rust port of Mojang's [Brigadier] 1.3.11, the command library of the Minecraft
//! server: the command tree, parsing with Brigadier's exact candidate selection, execution with
//! redirects and forks, usage strings, ambiguity detection and completion suggestions.
//!
//! * [`CommandDispatcher`] owns a [`CommandTree`] (an arena of [`CommandNode`]s addressed by
//!   [`NodeId`]) and parses, executes and completes input.
//! * [`literal`] and [`argument`] start [`ArgumentBuilder`]s; children, commands
//!   ([`ArgumentBuilder::executes`]), requirements ([`Requirement`]), redirects and forks are
//!   set fluently, as in Java.
//! * [`StringReader`] reads arguments; [`CommandSyntaxError`] reports failures with
//!   Brigadier's English messages, a translation-friendly [`ErrorType`] and typed arguments.
//! * [`Suggestions`] and [`SuggestionsBuilder`] collect completions.
//! * [`arguments`] has the built-in argument types and the [`ArgumentType`] trait that
//!   application argument types implement (including the [`ArgumentWire`] hook for the
//!   `commands` packet).
//!
//! The dispatcher is generic over the command source `S`. Requirements are data
//! ([`Requirement::Level`] checks [`Source::permission_level`]), so a tree can be filtered per
//! permission level without running code.
//!
//! ## Strings are UTF-16
//!
//! Brigadier works on Java strings, so every cursor, range, error position, context window and
//! suggestion `start`/`length` is a UTF-16 code unit index, and the vanilla client relies on
//! that. This crate keeps the input as UTF-16 internally and reports every position in UTF-16
//! units. The Java library functions Brigadier uses are mirrored in [`java`]
//! (`Character.isWhitespace`, `toLowerCase(Locale.ROOT)`, `compareToIgnoreCase`, number
//! parsing and formatting).
//!
//! ## Deviations from Brigadier
//!
//! * **Synchronous suggestions.** Brigadier returns `CompletableFuture`s; here suggestion
//!   providers and argument types return [`Suggestions`] directly.
//! * **Errors instead of exceptions.** Programming errors Brigadier reports with runtime
//!   exceptions are typed results ([`CannotAddRoot`], [`ArgumentError`], `None` from
//!   [`CommandTree::create_builder`] on the root and from [`ContextChain::new`]); builder
//!   misuse (`then` after `redirect`, `redirect` after `then`) panics, as Java throws. Argument
//!   parsers return [`CommandSyntaxError`]s, so Brigadier's wrapping of unexpected parser
//!   exceptions into "Could not parse command" does not occur (the error kind exists for
//!   applications that want it).
//! * **Out-of-range positions** are clamped (peeking past the end yields unit 0, suggestion
//!   cursors are clamped to the input) where Java would throw.
//! * **Split surrogate pairs.** A range that cuts a surrogate pair yields U+FFFD for the half
//!   in Rust strings, where Java would keep the lone surrogate.
//! * **Identity.** Context and node equality compare node ids, command `Arc` pointers and
//!   messages by plain text, where Java compares nodes structurally and messages by identity.
//! * **Sorting.** Suggestion order reproduces Java's hash-set iteration and sort (see
//!   [`suggestion`]); for 32 or more suggestions mixing integer and text suggestions (never
//!   produced by vanilla) the order of incomparable entries may differ.
//!
//! [Brigadier]: https://github.com/Mojang/brigadier

#![forbid(unsafe_code)]

pub mod arguments;
pub mod builder;
pub mod context;
pub mod dispatcher;
pub mod error;
pub mod java;
pub mod message;
pub mod range;
pub mod reader;
pub mod suggestion;
pub mod tree;

pub use arguments::{ArgumentType, ArgumentValue, ArgumentWire};
pub use builder::{ArgumentBuilder, argument, literal};
pub use context::{
    ArgumentError, CommandContext, CommandContextBuilder, ContextChain, ParsedArgument,
    ParsedCommandNode, ResultConsumer, Stage,
};
pub use dispatcher::{CommandDispatcher, ParseResults};
pub use error::{BuiltInErrorType, CommandSyntaxError, ErrorType, built_in};
pub use message::{LiteralMessage, Message, MessageArg, MessageContent};
pub use range::StringRange;
pub use reader::StringReader;
pub use suggestion::{Suggestion, Suggestions, SuggestionsBuilder};
pub use tree::{
    CannotAddRoot, Command, CommandNode, CommandTree, NodeId, NodeKind, RedirectModifier,
    Requirement, Source, SuggestionProvider,
};
