// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! [`CommandSyntaxError`] (Brigadier's `CommandSyntaxException`) and the built-in error kinds.
//!
//! Every error carries:
//!
//! * an [`ErrorType`]: a built-in kind ([`BuiltInErrorType`]) or an application id;
//! * the rendered [`Message`] (Brigadier's exact English text for built-in kinds);
//! * the typed [`MessageArg`]s in the order vanilla passes them to its translation key (see
//!   [`BuiltInErrorType::translation_key`]), so the application can build a translatable text;
//! * optionally the input and the cursor (UTF-16 units) where the error happened.
//!
//! The constructors in [`built_in`] replace `CommandSyntaxException.BUILT_IN_EXCEPTIONS`;
//! `createWithContext(reader, ...)` is `built_in::kind(...).with_context(&reader)`.

use std::fmt;
use std::sync::Arc;

use crate::java;
use crate::message::{Message, MessageArg};
use crate::reader::StringReader;

/// How many UTF-16 units of input precede `<--[HERE]` in [`CommandSyntaxError::context`].
pub const CONTEXT_AMOUNT: usize = 10;

/// Identifies the kind of a [`CommandSyntaxError`] (Brigadier's `CommandExceptionType`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ErrorType {
    /// One of Brigadier's built-in kinds.
    BuiltIn(BuiltInErrorType),
    /// An application-defined kind, identified by a stable id (typically its translation key).
    Custom(&'static str),
}

impl ErrorType {
    /// The vanilla translation key for built-in kinds, or the custom id.
    pub fn translation_key(self) -> &'static str {
        match self {
            Self::BuiltIn(kind) => kind.translation_key(),
            Self::Custom(id) => id,
        }
    }
}

impl From<BuiltInErrorType> for ErrorType {
    fn from(kind: BuiltInErrorType) -> Self {
        Self::BuiltIn(kind)
    }
}

/// Brigadier's built-in error kinds (`BuiltInExceptionProvider`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[allow(missing_docs)] // The variant names are Brigadier's provider method names.
pub enum BuiltInErrorType {
    DoubleTooLow,
    DoubleTooHigh,
    FloatTooLow,
    FloatTooHigh,
    IntegerTooLow,
    IntegerTooHigh,
    LongTooLow,
    LongTooHigh,
    LiteralIncorrect,
    ReaderExpectedStartOfQuote,
    ReaderExpectedEndOfQuote,
    ReaderInvalidEscape,
    ReaderInvalidBool,
    ReaderInvalidInt,
    ReaderExpectedInt,
    ReaderInvalidLong,
    ReaderExpectedLong,
    ReaderInvalidDouble,
    ReaderExpectedDouble,
    ReaderInvalidFloat,
    ReaderExpectedFloat,
    ReaderExpectedBool,
    ReaderExpectedSymbol,
    DispatcherUnknownCommand,
    DispatcherUnknownArgument,
    DispatcherExpectedArgumentSeparator,
    DispatcherParseException,
}

impl BuiltInErrorType {
    /// The translation key vanilla's exception provider uses for this kind. The error's
    /// [`CommandSyntaxError::args`] are in that key's argument order (for the range kinds:
    /// limit first, then the value found).
    pub fn translation_key(self) -> &'static str {
        match self {
            Self::DoubleTooLow => "argument.double.low",
            Self::DoubleTooHigh => "argument.double.big",
            Self::FloatTooLow => "argument.float.low",
            Self::FloatTooHigh => "argument.float.big",
            Self::IntegerTooLow => "argument.integer.low",
            Self::IntegerTooHigh => "argument.integer.big",
            Self::LongTooLow => "argument.long.low",
            Self::LongTooHigh => "argument.long.big",
            Self::LiteralIncorrect => "argument.literal.incorrect",
            Self::ReaderExpectedStartOfQuote => "parsing.quote.expected.start",
            Self::ReaderExpectedEndOfQuote => "parsing.quote.expected.end",
            Self::ReaderInvalidEscape => "parsing.quote.escape",
            Self::ReaderInvalidBool => "parsing.bool.invalid",
            Self::ReaderInvalidInt => "parsing.int.invalid",
            Self::ReaderExpectedInt => "parsing.int.expected",
            Self::ReaderInvalidLong => "parsing.long.invalid",
            Self::ReaderExpectedLong => "parsing.long.expected",
            Self::ReaderInvalidDouble => "parsing.double.invalid",
            Self::ReaderExpectedDouble => "parsing.double.expected",
            Self::ReaderInvalidFloat => "parsing.float.invalid",
            Self::ReaderExpectedFloat => "parsing.float.expected",
            Self::ReaderExpectedBool => "parsing.bool.expected",
            Self::ReaderExpectedSymbol => "parsing.expected",
            Self::DispatcherUnknownCommand => "command.unknown.command",
            Self::DispatcherUnknownArgument => "command.unknown.argument",
            Self::DispatcherExpectedArgumentSeparator => "command.expected.separator",
            Self::DispatcherParseException => "command.exception",
        }
    }
}

/// A command parse or execution failure (`CommandSyntaxException`).
#[derive(Clone, Debug, PartialEq)]
pub struct CommandSyntaxError {
    error_type: ErrorType,
    message: Message,
    args: Vec<MessageArg>,
    input: Option<Arc<str>>,
    cursor: Option<usize>,
}

impl CommandSyntaxError {
    /// An error without input context (`new CommandSyntaxException(type, message)`).
    pub fn new(error_type: impl Into<ErrorType>, message: impl Into<Message>) -> Self {
        Self {
            error_type: error_type.into(),
            message: message.into(),
            args: Vec::new(),
            input: None,
            cursor: None,
        }
    }

    /// Sets the message arguments (in translation-key order).
    #[must_use]
    pub fn with_args(mut self, args: Vec<MessageArg>) -> Self {
        self.args = args;
        self
    }

    /// Attaches the reader's input and current cursor (`createWithContext(reader, ...)`).
    #[must_use]
    pub fn with_context(mut self, reader: &StringReader) -> Self {
        self.input = Some(reader.shared_string());
        self.cursor = Some(reader.cursor());
        self
    }

    /// Attaches an input and a cursor in UTF-16 units.
    #[must_use]
    pub fn with_input(mut self, input: impl Into<Arc<str>>, cursor: usize) -> Self {
        self.input = Some(input.into());
        self.cursor = Some(cursor);
        self
    }

    /// The kind of error (`getType()`).
    pub fn error_type(&self) -> ErrorType {
        self.error_type
    }

    /// The message without position information (`getRawMessage()`).
    pub fn raw_message(&self) -> &Message {
        &self.message
    }

    /// The typed message arguments, in translation-key order.
    pub fn args(&self) -> &[MessageArg] {
        &self.args
    }

    /// The input the error refers to, if any (`getInput()`).
    pub fn input(&self) -> Option<&str> {
        self.input.as_deref()
    }

    /// The error position in UTF-16 units, if any (`getCursor()`; Java uses `-1` for none).
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// The message followed by `" at position N: <context>"` when there is a context
    /// (`getMessage()`).
    pub fn message(&self) -> String {
        let mut message = self.message.string();
        if let (Some(context), Some(cursor)) = (self.context(), self.cursor) {
            message.push_str(" at position ");
            message.push_str(&cursor.to_string());
            message.push_str(": ");
            message.push_str(&context);
        }
        message
    }

    /// Up to [`CONTEXT_AMOUNT`] UTF-16 units before the cursor (prefixed with `...` when more
    /// input precedes them) followed by `<--[HERE]` (`getContext()`).
    pub fn context(&self) -> Option<String> {
        let input = self.input.as_deref()?;
        let cursor = self.cursor?;
        let units = java::to_utf16(input);
        let cursor = cursor.min(units.len());
        let mut context = String::new();
        if cursor > CONTEXT_AMOUNT {
            context.push_str("...");
        }
        context.push_str(&java::utf16_substring(
            &units,
            cursor.saturating_sub(CONTEXT_AMOUNT),
            cursor,
        ));
        context.push_str("<--[HERE]");
        Some(context)
    }
}

impl fmt::Display for CommandSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for CommandSyntaxError {}

/// An application error kind with a fixed message (`SimpleCommandExceptionType`).
#[derive(Clone, Debug)]
pub struct SimpleCommandErrorType {
    id: &'static str,
    message: Message,
}

impl SimpleCommandErrorType {
    /// A kind with id `id` (see [`ErrorType::Custom`]) and a fixed message.
    pub fn new(id: &'static str, message: impl Into<Message>) -> Self {
        Self {
            id,
            message: message.into(),
        }
    }

    /// The error type of the errors this creates.
    pub fn error_type(&self) -> ErrorType {
        ErrorType::Custom(self.id)
    }

    /// An error without context.
    pub fn create(&self) -> CommandSyntaxError {
        CommandSyntaxError::new(self.error_type(), self.message.clone())
    }

    /// An error at the reader's cursor.
    pub fn create_with_context(&self, reader: &StringReader) -> CommandSyntaxError {
        self.create().with_context(reader)
    }
}

/// Builds the message of a [`DynamicCommandErrorType`] from its arguments.
pub type MessageFunction = Arc<dyn Fn(&[MessageArg]) -> Message + Send + Sync>;

/// An application error kind whose message depends on arguments
/// (`DynamicCommandExceptionType` and its 2/3/4/N-argument variants).
#[derive(Clone)]
pub struct DynamicCommandErrorType {
    id: &'static str,
    function: MessageFunction,
}

impl DynamicCommandErrorType {
    /// A kind with id `id` whose message is computed by `function`.
    pub fn new(
        id: &'static str,
        function: impl Fn(&[MessageArg]) -> Message + Send + Sync + 'static,
    ) -> Self {
        Self {
            id,
            function: Arc::new(function),
        }
    }

    /// The error type of the errors this creates.
    pub fn error_type(&self) -> ErrorType {
        ErrorType::Custom(self.id)
    }

    /// An error without context.
    pub fn create(&self, args: Vec<MessageArg>) -> CommandSyntaxError {
        CommandSyntaxError::new(self.error_type(), (self.function)(&args)).with_args(args)
    }

    /// An error at the reader's cursor.
    pub fn create_with_context(
        &self,
        reader: &StringReader,
        args: Vec<MessageArg>,
    ) -> CommandSyntaxError {
        self.create(args).with_context(reader)
    }
}

impl fmt::Debug for DynamicCommandErrorType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicCommandErrorType")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Constructors for Brigadier's built-in errors, with Brigadier's exact English messages.
///
/// Each returns an error without context; chain [`CommandSyntaxError::with_context`] for
/// `createWithContext`.
pub mod built_in {
    use super::{BuiltInErrorType as T, CommandSyntaxError};
    use crate::java::{format_double, format_float};
    use crate::message::MessageArg;

    fn error(kind: T, message: String, args: Vec<MessageArg>) -> CommandSyntaxError {
        CommandSyntaxError::new(kind, message).with_args(args)
    }

    fn simple(kind: T, message: &str) -> CommandSyntaxError {
        CommandSyntaxError::new(kind, message)
    }

    fn text(value: &str) -> MessageArg {
        MessageArg::Text(value.to_owned())
    }

    /// "Double must not be less than {min}, found {found}".
    pub fn double_too_low(found: f64, min: f64) -> CommandSyntaxError {
        error(
            T::DoubleTooLow,
            format!(
                "Double must not be less than {}, found {}",
                format_double(min),
                format_double(found)
            ),
            vec![MessageArg::Double(min), MessageArg::Double(found)],
        )
    }

    /// "Double must not be more than {max}, found {found}".
    pub fn double_too_high(found: f64, max: f64) -> CommandSyntaxError {
        error(
            T::DoubleTooHigh,
            format!(
                "Double must not be more than {}, found {}",
                format_double(max),
                format_double(found)
            ),
            vec![MessageArg::Double(max), MessageArg::Double(found)],
        )
    }

    /// "Float must not be less than {min}, found {found}".
    pub fn float_too_low(found: f32, min: f32) -> CommandSyntaxError {
        error(
            T::FloatTooLow,
            format!(
                "Float must not be less than {}, found {}",
                format_float(min),
                format_float(found)
            ),
            vec![MessageArg::Float(min), MessageArg::Float(found)],
        )
    }

    /// "Float must not be more than {max}, found {found}".
    pub fn float_too_high(found: f32, max: f32) -> CommandSyntaxError {
        error(
            T::FloatTooHigh,
            format!(
                "Float must not be more than {}, found {}",
                format_float(max),
                format_float(found)
            ),
            vec![MessageArg::Float(max), MessageArg::Float(found)],
        )
    }

    /// "Integer must not be less than {min}, found {found}".
    pub fn integer_too_low(found: i32, min: i32) -> CommandSyntaxError {
        error(
            T::IntegerTooLow,
            format!("Integer must not be less than {min}, found {found}"),
            vec![MessageArg::Int(min), MessageArg::Int(found)],
        )
    }

    /// "Integer must not be more than {max}, found {found}".
    pub fn integer_too_high(found: i32, max: i32) -> CommandSyntaxError {
        error(
            T::IntegerTooHigh,
            format!("Integer must not be more than {max}, found {found}"),
            vec![MessageArg::Int(max), MessageArg::Int(found)],
        )
    }

    /// "Long must not be less than {min}, found {found}".
    pub fn long_too_low(found: i64, min: i64) -> CommandSyntaxError {
        error(
            T::LongTooLow,
            format!("Long must not be less than {min}, found {found}"),
            vec![MessageArg::Long(min), MessageArg::Long(found)],
        )
    }

    /// "Long must not be more than {max}, found {found}".
    pub fn long_too_high(found: i64, max: i64) -> CommandSyntaxError {
        error(
            T::LongTooHigh,
            format!("Long must not be more than {max}, found {found}"),
            vec![MessageArg::Long(max), MessageArg::Long(found)],
        )
    }

    /// "Expected literal {expected}".
    pub fn literal_incorrect(expected: &str) -> CommandSyntaxError {
        error(
            T::LiteralIncorrect,
            format!("Expected literal {expected}"),
            vec![text(expected)],
        )
    }

    /// "Expected quote to start a string".
    pub fn reader_expected_start_of_quote() -> CommandSyntaxError {
        simple(
            T::ReaderExpectedStartOfQuote,
            "Expected quote to start a string",
        )
    }

    /// "Unclosed quoted string".
    pub fn reader_expected_end_of_quote() -> CommandSyntaxError {
        simple(T::ReaderExpectedEndOfQuote, "Unclosed quoted string")
    }

    /// "Invalid escape sequence '{character}' in quoted string".
    pub fn reader_invalid_escape(character: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidEscape,
            format!("Invalid escape sequence '{character}' in quoted string"),
            vec![text(character)],
        )
    }

    /// "Invalid bool, expected true or false but found '{value}'".
    pub fn reader_invalid_bool(value: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidBool,
            format!("Invalid bool, expected true or false but found '{value}'"),
            vec![text(value)],
        )
    }

    /// "Invalid integer '{value}'".
    pub fn reader_invalid_int(value: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidInt,
            format!("Invalid integer '{value}'"),
            vec![text(value)],
        )
    }

    /// "Expected integer".
    pub fn reader_expected_int() -> CommandSyntaxError {
        simple(T::ReaderExpectedInt, "Expected integer")
    }

    /// "Invalid long '{value}'".
    pub fn reader_invalid_long(value: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidLong,
            format!("Invalid long '{value}'"),
            vec![text(value)],
        )
    }

    /// "Expected long".
    pub fn reader_expected_long() -> CommandSyntaxError {
        simple(T::ReaderExpectedLong, "Expected long")
    }

    /// "Invalid double '{value}'".
    pub fn reader_invalid_double(value: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidDouble,
            format!("Invalid double '{value}'"),
            vec![text(value)],
        )
    }

    /// "Expected double".
    pub fn reader_expected_double() -> CommandSyntaxError {
        simple(T::ReaderExpectedDouble, "Expected double")
    }

    /// "Invalid float '{value}'".
    pub fn reader_invalid_float(value: &str) -> CommandSyntaxError {
        error(
            T::ReaderInvalidFloat,
            format!("Invalid float '{value}'"),
            vec![text(value)],
        )
    }

    /// "Expected float".
    pub fn reader_expected_float() -> CommandSyntaxError {
        simple(T::ReaderExpectedFloat, "Expected float")
    }

    /// "Expected bool".
    pub fn reader_expected_bool() -> CommandSyntaxError {
        simple(T::ReaderExpectedBool, "Expected bool")
    }

    /// "Expected '{symbol}'".
    pub fn reader_expected_symbol(symbol: &str) -> CommandSyntaxError {
        error(
            T::ReaderExpectedSymbol,
            format!("Expected '{symbol}'"),
            vec![text(symbol)],
        )
    }

    /// "Unknown command".
    pub fn dispatcher_unknown_command() -> CommandSyntaxError {
        simple(T::DispatcherUnknownCommand, "Unknown command")
    }

    /// "Incorrect argument for command".
    pub fn dispatcher_unknown_argument() -> CommandSyntaxError {
        simple(
            T::DispatcherUnknownArgument,
            "Incorrect argument for command",
        )
    }

    /// "Expected whitespace to end one argument, but found trailing data".
    pub fn dispatcher_expected_argument_separator() -> CommandSyntaxError {
        simple(
            T::DispatcherExpectedArgumentSeparator,
            "Expected whitespace to end one argument, but found trailing data",
        )
    }

    /// "Could not parse command: {message}" (Brigadier wraps unexpected parser exceptions in
    /// this; Rust argument types return errors instead, but they may use it too).
    pub fn dispatcher_parse_exception(message: &str) -> CommandSyntaxError {
        error(
            T::DispatcherParseException,
            format!("Could not parse command: {message}"),
            vec![text(message)],
        )
    }
}
