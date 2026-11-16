// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Opaque messages (error texts and suggestion tooltips) and their arguments.
//!
//! Brigadier's `Message` is an interface with a single `getString()`; Minecraft passes text
//! components through it. [`Message`] keeps that shape: it wraps any [`MessageContent`], which
//! the application can downcast back to its own text type ([`Message::downcast_ref`]).

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::java;

/// Content of a [`Message`]: something that can be rendered as plain text.
///
/// Implement it for an application text type (for example a Minecraft text component) to use
/// that type as error messages and suggestion tooltips.
pub trait MessageContent: Any + fmt::Debug + Send + Sync {
    /// Plain-text rendering (`Message.getString()`).
    fn string(&self) -> String;
}

/// A shared, opaque message: a literal string or an application-defined [`MessageContent`].
///
/// Two messages are equal when their plain-text renderings are equal.
#[derive(Clone)]
pub struct Message(Arc<dyn MessageContent>);

impl Message {
    /// A plain literal message (`new LiteralMessage(text)`).
    pub fn literal(text: impl Into<String>) -> Self {
        Self(Arc::new(LiteralMessage(text.into())))
    }

    /// Wraps application content.
    pub fn new(content: impl MessageContent) -> Self {
        Self(Arc::new(content))
    }

    /// Plain-text rendering (`getString()`).
    pub fn string(&self) -> String {
        self.0.string()
    }

    /// The content as `T`, if it is one.
    pub fn downcast_ref<T: MessageContent>(&self) -> Option<&T> {
        let content: &dyn Any = self.0.as_ref();
        content.downcast_ref::<T>()
    }

    /// `String.hashCode` of the plain text; used to emulate Java hash-set ordering.
    pub(crate) fn java_hash(&self) -> i32 {
        java::string_hash(&self.string())
    }
}

impl PartialEq for Message {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.string() == other.string()
    }
}

impl Eq for Message {}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.string())
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self::literal(text)
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::literal(text)
    }
}

/// A plain string message (`LiteralMessage`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct LiteralMessage(pub String);

impl MessageContent for LiteralMessage {
    fn string(&self) -> String {
        self.0.clone()
    }
}

/// An argument of an error message, kept typed so that the application can build a
/// translatable text with primitive arguments (vanilla's `Component.translatableEscape` keeps
/// numbers and booleans as such).
#[derive(Clone, PartialEq, Debug)]
pub enum MessageArg {
    /// A Java `int`.
    Int(i32),
    /// A Java `long`.
    Long(i64),
    /// A Java `float`.
    Float(f32),
    /// A Java `double`.
    Double(f64),
    /// A Java `boolean`.
    Bool(bool),
    /// Any other value, already rendered as text.
    Text(String),
}

impl fmt::Display for MessageArg {
    /// Renders the argument as Java's `String.valueOf` would.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(v) => write!(f, "{v}"),
            Self::Long(v) => write!(f, "{v}"),
            Self::Float(v) => f.write_str(&java::format_float(*v)),
            Self::Double(v) => f.write_str(&java::format_double(*v)),
            Self::Bool(v) => write!(f, "{v}"),
            Self::Text(v) => f.write_str(v),
        }
    }
}
