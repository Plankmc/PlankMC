// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Argument types: the [`ArgumentType`] trait, parsed values ([`ArgumentValue`]) and
//! Brigadier's built-in types (`bool`, `integer`, `long`, `float`, `double`, `string`).
//!
//! An application adds its own types (Minecraft's entity selectors, coordinates, ...) by
//! implementing [`ArgumentType`]. Parsed values are stored type-erased in an
//! [`ArgumentValue`] and read back with [`CommandContext::argument`].

use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use crate::context::{ArgumentError, CommandContext};
use crate::error::{CommandSyntaxError, built_in};
use crate::java;
use crate::reader::StringReader;
use crate::suggestion::{Suggestions, SuggestionsBuilder};

/// Equality across type-erased values: implemented for every `T: Any + PartialEq`.
pub trait DynEq: Any {
    /// `self` as `Any`, to downcast.
    fn as_any(&self) -> &dyn Any;
    /// Whether `other` is a `Self` equal to `self`.
    fn dyn_eq(&self, other: &dyn Any) -> bool;
}

impl<T: Any + PartialEq> DynEq for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn dyn_eq(&self, other: &dyn Any) -> bool {
        other.downcast_ref::<T>().is_some_and(|other| self == other)
    }
}

/// How an argument type appears in the clientbound `commands` packet: the parser's registry
/// name (`minecraft:command_argument_type`) and its encoded properties.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ArgumentWire {
    /// Registry name of the parser, such as `minecraft:integer`.
    pub parser: Cow<'static, str>,
    /// The parser's properties, already encoded for the wire.
    pub properties: Vec<u8>,
}

impl ArgumentWire {
    /// A parser without properties.
    pub fn new(parser: impl Into<Cow<'static, str>>) -> Self {
        Self {
            parser: parser.into(),
            properties: Vec::new(),
        }
    }

    /// A parser with encoded properties.
    pub fn with_properties(parser: impl Into<Cow<'static, str>>, properties: Vec<u8>) -> Self {
        Self {
            parser: parser.into(),
            properties,
        }
    }
}

/// A parser for one argument (`ArgumentType<T>`), for command sources of type `S`.
///
/// Equality (needed for structural node equality and ambiguity detection) comes from
/// [`DynEq`], so implementors derive or implement `PartialEq`. `Debug` stands in for Java's
/// `toString` in diagnostics.
pub trait ArgumentType<S>: DynEq + fmt::Debug + Send + Sync {
    /// Parses the argument at the reader's cursor (`parse(reader)`).
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError>;

    /// Parses with access to the command source (`parse(reader, source)`, new in Brigadier
    /// 1.3); by default it ignores the source.
    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &S,
    ) -> Result<ArgumentValue, CommandSyntaxError> {
        let _ = source;
        self.parse(reader)
    }

    /// Suggestions for this argument (`listSuggestions`); none by default. Errors count as no
    /// suggestions. Computed synchronously (Brigadier returns a `CompletableFuture`).
    fn list_suggestions(
        &self,
        context: &CommandContext<S>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let _ = (context, builder);
        Ok(Suggestions::empty())
    }

    /// Example inputs, used to detect ambiguities (`getExamples`).
    fn examples(&self) -> Vec<String> {
        Vec::new()
    }

    /// The parser id and properties for the `commands` packet, if this type can be sent.
    fn wire(&self) -> Option<ArgumentWire> {
        None
    }
}

/// Whether two argument types are equal (same type and equal configuration).
pub fn argument_types_equal<S: 'static>(a: &dyn ArgumentType<S>, b: &dyn ArgumentType<S>) -> bool {
    a.dyn_eq(b.as_any())
}

trait AnyValue: Any + fmt::Debug + Send + Sync {
    fn value_eq(&self, other: &dyn Any) -> bool;
    fn type_name(&self) -> &'static str;
}

impl<T: Any + fmt::Debug + Send + Sync + PartialEq> AnyValue for T {
    fn value_eq(&self, other: &dyn Any) -> bool {
        other.downcast_ref::<T>().is_some_and(|other| self == other)
    }

    fn type_name(&self) -> &'static str {
        std::any::type_name::<T>()
    }
}

/// A parsed argument value of any type (`T` of `ParsedArgument<S, T>`), shared and cheap to
/// clone. Values must be `PartialEq + Debug + Send + Sync + 'static`.
#[derive(Clone)]
pub struct ArgumentValue(Arc<dyn AnyValue>);

impl ArgumentValue {
    /// Wraps a value.
    pub fn new<T: Any + fmt::Debug + Send + Sync + PartialEq>(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// The value as `T`, if it is one.
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        let value: &dyn Any = self.0.as_ref();
        value.downcast_ref::<T>()
    }

    /// Whether the value is a `T`.
    pub fn is<T: Any>(&self) -> bool {
        self.downcast_ref::<T>().is_some()
    }

    /// The Rust type name of the value (for error messages).
    pub fn type_name(&self) -> &'static str {
        self.0.type_name()
    }
}

impl PartialEq for ArgumentValue {
    fn eq(&self, other: &Self) -> bool {
        let other: &dyn Any = other.0.as_ref();
        self.0.value_eq(other)
    }
}

impl fmt::Debug for ArgumentValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

/// Encodes the min/max properties shared by the numeric parsers: a flags byte (0x01 min,
/// 0x02 max) followed by the present bounds, big-endian.
fn numeric_properties<const N: usize>(min: Option<[u8; N]>, max: Option<[u8; N]>) -> Vec<u8> {
    let mut flags = 0u8;
    if min.is_some() {
        flags |= 0x01;
    }
    if max.is_some() {
        flags |= 0x02;
    }
    let mut out = vec![flags];
    out.extend(min.iter().flatten());
    out.extend(max.iter().flatten());
    out
}

/// `bool`: `true` or `false` (`BoolArgumentType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct BoolArgumentType;

/// `BoolArgumentType.bool()`.
pub fn bool_arg() -> BoolArgumentType {
    BoolArgumentType
}

impl BoolArgumentType {
    /// Parses a boolean.
    pub fn parse_value(self, reader: &mut StringReader) -> Result<bool, CommandSyntaxError> {
        reader.read_boolean()
    }
}

impl<S> ArgumentType<S> for BoolArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<S>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if "true".starts_with(builder.remaining_lower_case()) {
            builder.suggest("true");
        }
        if "false".starts_with(builder.remaining_lower_case()) {
            builder.suggest("false");
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        vec!["true".into(), "false".into()]
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:bool"))
    }
}

/// Reads a boolean argument (`BoolArgumentType.getBool`).
pub fn get_bool<S>(context: &CommandContext<S>, name: &str) -> Result<bool, ArgumentError> {
    context.argument::<bool>(name).copied()
}

/// `integer(min, max)`: a 32-bit integer in a range (`IntegerArgumentType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct IntegerArgumentType {
    minimum: i32,
    maximum: i32,
}

/// `integer()`: any `int`.
pub fn integer() -> IntegerArgumentType {
    integer_range(i32::MIN, i32::MAX)
}

/// `integer(min)`.
pub fn integer_min(min: i32) -> IntegerArgumentType {
    integer_range(min, i32::MAX)
}

/// `integer(min, max)`.
pub fn integer_range(min: i32, max: i32) -> IntegerArgumentType {
    IntegerArgumentType {
        minimum: min,
        maximum: max,
    }
}

impl IntegerArgumentType {
    /// The lower bound.
    pub fn minimum(self) -> i32 {
        self.minimum
    }

    /// The upper bound.
    pub fn maximum(self) -> i32 {
        self.maximum
    }

    /// Parses an integer and checks the range (the cursor goes back to the start on failure).
    pub fn parse_value(self, reader: &mut StringReader) -> Result<i32, CommandSyntaxError> {
        let start = reader.cursor();
        let result = reader.read_int()?;
        if result < self.minimum {
            reader.set_cursor(start);
            return Err(built_in::integer_too_low(result, self.minimum).with_context(reader));
        }
        if result > self.maximum {
            reader.set_cursor(start);
            return Err(built_in::integer_too_high(result, self.maximum).with_context(reader));
        }
        Ok(result)
    }
}

impl fmt::Display for IntegerArgumentType {
    /// Brigadier's `toString`: `integer()`, `integer(min)` or `integer(min, max)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.minimum == i32::MIN && self.maximum == i32::MAX {
            f.write_str("integer()")
        } else if self.maximum == i32::MAX {
            write!(f, "integer({})", self.minimum)
        } else {
            write!(f, "integer({}, {})", self.minimum, self.maximum)
        }
    }
}

impl<S> ArgumentType<S> for IntegerArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        vec!["0".into(), "123".into(), "-123".into()]
    }

    fn wire(&self) -> Option<ArgumentWire> {
        let min = (self.minimum != i32::MIN).then(|| self.minimum.to_be_bytes());
        let max = (self.maximum != i32::MAX).then(|| self.maximum.to_be_bytes());
        Some(ArgumentWire::with_properties(
            "minecraft:integer",
            numeric_properties(min, max),
        ))
    }
}

/// Reads an integer argument (`IntegerArgumentType.getInteger`).
pub fn get_integer<S>(context: &CommandContext<S>, name: &str) -> Result<i32, ArgumentError> {
    context.argument::<i32>(name).copied()
}

/// `longArg(min, max)`: a 64-bit integer in a range (`LongArgumentType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LongArgumentType {
    minimum: i64,
    maximum: i64,
}

/// `longArg()`: any `long`.
pub fn long_arg() -> LongArgumentType {
    long_range(i64::MIN, i64::MAX)
}

/// `longArg(min)`.
pub fn long_min(min: i64) -> LongArgumentType {
    long_range(min, i64::MAX)
}

/// `longArg(min, max)`.
pub fn long_range(min: i64, max: i64) -> LongArgumentType {
    LongArgumentType {
        minimum: min,
        maximum: max,
    }
}

impl LongArgumentType {
    /// The lower bound.
    pub fn minimum(self) -> i64 {
        self.minimum
    }

    /// The upper bound.
    pub fn maximum(self) -> i64 {
        self.maximum
    }

    /// Parses a long and checks the range (the cursor goes back to the start on failure).
    pub fn parse_value(self, reader: &mut StringReader) -> Result<i64, CommandSyntaxError> {
        let start = reader.cursor();
        let result = reader.read_long()?;
        if result < self.minimum {
            reader.set_cursor(start);
            return Err(built_in::long_too_low(result, self.minimum).with_context(reader));
        }
        if result > self.maximum {
            reader.set_cursor(start);
            return Err(built_in::long_too_high(result, self.maximum).with_context(reader));
        }
        Ok(result)
    }
}

impl fmt::Display for LongArgumentType {
    /// Brigadier's `toString`: `longArg()`, `longArg(min)` or `longArg(min, max)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.minimum == i64::MIN && self.maximum == i64::MAX {
            f.write_str("longArg()")
        } else if self.maximum == i64::MAX {
            write!(f, "longArg({})", self.minimum)
        } else {
            write!(f, "longArg({}, {})", self.minimum, self.maximum)
        }
    }
}

impl<S> ArgumentType<S> for LongArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        vec!["0".into(), "123".into(), "-123".into()]
    }

    fn wire(&self) -> Option<ArgumentWire> {
        let min = (self.minimum != i64::MIN).then(|| self.minimum.to_be_bytes());
        let max = (self.maximum != i64::MAX).then(|| self.maximum.to_be_bytes());
        Some(ArgumentWire::with_properties(
            "minecraft:long",
            numeric_properties(min, max),
        ))
    }
}

/// Reads a long argument (`LongArgumentType.getLong`).
pub fn get_long<S>(context: &CommandContext<S>, name: &str) -> Result<i64, ArgumentError> {
    context.argument::<i64>(name).copied()
}

/// `floatArg(min, max)`: a 32-bit float in a range (`FloatArgumentType`).
///
/// Equality compares the bounds with `==`, like Java's `equals` on primitive fields.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FloatArgumentType {
    minimum: f32,
    maximum: f32,
}

/// `floatArg()`: `-Float.MAX_VALUE..=Float.MAX_VALUE`.
pub fn float_arg() -> FloatArgumentType {
    float_range(-f32::MAX, f32::MAX)
}

/// `floatArg(min)`.
pub fn float_min(min: f32) -> FloatArgumentType {
    float_range(min, f32::MAX)
}

/// `floatArg(min, max)`.
pub fn float_range(min: f32, max: f32) -> FloatArgumentType {
    FloatArgumentType {
        minimum: min,
        maximum: max,
    }
}

impl FloatArgumentType {
    /// The lower bound.
    pub fn minimum(self) -> f32 {
        self.minimum
    }

    /// The upper bound.
    pub fn maximum(self) -> f32 {
        self.maximum
    }

    /// Parses a float and checks the range (the cursor goes back to the start on failure).
    pub fn parse_value(self, reader: &mut StringReader) -> Result<f32, CommandSyntaxError> {
        let start = reader.cursor();
        let result = reader.read_float()?;
        if result < self.minimum {
            reader.set_cursor(start);
            return Err(built_in::float_too_low(result, self.minimum).with_context(reader));
        }
        if result > self.maximum {
            reader.set_cursor(start);
            return Err(built_in::float_too_high(result, self.maximum).with_context(reader));
        }
        Ok(result)
    }
}

impl fmt::Display for FloatArgumentType {
    /// Brigadier's `toString`: `float()`, `float(min)` or `float(min, max)`.
    #[allow(clippy::float_cmp)] // Exact comparison with the default bounds, as in Java.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.minimum == -f32::MAX && self.maximum == f32::MAX {
            f.write_str("float()")
        } else if self.maximum == f32::MAX {
            write!(f, "float({})", java::format_float(self.minimum))
        } else {
            write!(
                f,
                "float({}, {})",
                java::format_float(self.minimum),
                java::format_float(self.maximum)
            )
        }
    }
}

impl<S> ArgumentType<S> for FloatArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["0", "1.2", ".5", "-1", "-.5", "-1234.56"]
            .map(String::from)
            .to_vec()
    }

    #[allow(clippy::float_cmp)] // Exact comparison with the default bounds, as vanilla does.
    fn wire(&self) -> Option<ArgumentWire> {
        let min = (self.minimum != -f32::MAX).then(|| self.minimum.to_be_bytes());
        let max = (self.maximum != f32::MAX).then(|| self.maximum.to_be_bytes());
        Some(ArgumentWire::with_properties(
            "minecraft:float",
            numeric_properties(min, max),
        ))
    }
}

/// Reads a float argument (`FloatArgumentType.getFloat`).
pub fn get_float<S>(context: &CommandContext<S>, name: &str) -> Result<f32, ArgumentError> {
    context.argument::<f32>(name).copied()
}

/// `doubleArg(min, max)`: a 64-bit float in a range (`DoubleArgumentType`).
///
/// Equality compares the bounds with `==`, like Java's `equals` on primitive fields.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DoubleArgumentType {
    minimum: f64,
    maximum: f64,
}

/// `doubleArg()`: `-Double.MAX_VALUE..=Double.MAX_VALUE`.
pub fn double_arg() -> DoubleArgumentType {
    double_range(-f64::MAX, f64::MAX)
}

/// `doubleArg(min)`.
pub fn double_min(min: f64) -> DoubleArgumentType {
    double_range(min, f64::MAX)
}

/// `doubleArg(min, max)`.
pub fn double_range(min: f64, max: f64) -> DoubleArgumentType {
    DoubleArgumentType {
        minimum: min,
        maximum: max,
    }
}

impl DoubleArgumentType {
    /// The lower bound.
    pub fn minimum(self) -> f64 {
        self.minimum
    }

    /// The upper bound.
    pub fn maximum(self) -> f64 {
        self.maximum
    }

    /// Parses a double and checks the range (the cursor goes back to the start on failure).
    pub fn parse_value(self, reader: &mut StringReader) -> Result<f64, CommandSyntaxError> {
        let start = reader.cursor();
        let result = reader.read_double()?;
        if result < self.minimum {
            reader.set_cursor(start);
            return Err(built_in::double_too_low(result, self.minimum).with_context(reader));
        }
        if result > self.maximum {
            reader.set_cursor(start);
            return Err(built_in::double_too_high(result, self.maximum).with_context(reader));
        }
        Ok(result)
    }
}

impl fmt::Display for DoubleArgumentType {
    /// Brigadier's `toString`: `double()`, `double(min)` or `double(min, max)`.
    #[allow(clippy::float_cmp)] // Exact comparison with the default bounds, as in Java.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.minimum == -f64::MAX && self.maximum == f64::MAX {
            f.write_str("double()")
        } else if self.maximum == f64::MAX {
            write!(f, "double({})", java::format_double(self.minimum))
        } else {
            write!(
                f,
                "double({}, {})",
                java::format_double(self.minimum),
                java::format_double(self.maximum)
            )
        }
    }
}

impl<S> ArgumentType<S> for DoubleArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["0", "1.2", ".5", "-1", "-.5", "-1234.56"]
            .map(String::from)
            .to_vec()
    }

    #[allow(clippy::float_cmp)] // Exact comparison with the default bounds, as vanilla does.
    fn wire(&self) -> Option<ArgumentWire> {
        let min = (self.minimum != -f64::MAX).then(|| self.minimum.to_be_bytes());
        let max = (self.maximum != f64::MAX).then(|| self.maximum.to_be_bytes());
        Some(ArgumentWire::with_properties(
            "minecraft:double",
            numeric_properties(min, max),
        ))
    }
}

/// Reads a double argument (`DoubleArgumentType.getDouble`).
pub fn get_double<S>(context: &CommandContext<S>, name: &str) -> Result<f64, ArgumentError> {
    context.argument::<f64>(name).copied()
}

/// The three string flavours (`StringArgumentType.StringType`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StringType {
    /// One unquoted word (`SINGLE_WORD`).
    SingleWord,
    /// A word or a quoted phrase (`QUOTABLE_PHRASE`).
    QuotablePhrase,
    /// The rest of the input (`GREEDY_PHRASE`).
    GreedyPhrase,
}

impl StringType {
    /// Example inputs of this flavour.
    pub fn examples(self) -> Vec<String> {
        let examples: &[&str] = match self {
            Self::SingleWord => &["word", "words_with_underscores"],
            Self::QuotablePhrase => &["\"quoted phrase\"", "word", "\"\""],
            Self::GreedyPhrase => &["word", "words with spaces", "\"and symbols\""],
        };
        examples.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The enum ordinal sent in the `commands` packet.
    pub fn ordinal(self) -> u8 {
        match self {
            Self::SingleWord => 0,
            Self::QuotablePhrase => 1,
            Self::GreedyPhrase => 2,
        }
    }
}

/// `word()`, `string()` or `greedyString()` (`StringArgumentType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StringArgumentType {
    string_type: StringType,
}

/// `word()`: a single unquoted word.
pub fn word() -> StringArgumentType {
    StringArgumentType {
        string_type: StringType::SingleWord,
    }
}

/// `string()`: a word or a quoted phrase.
pub fn string() -> StringArgumentType {
    StringArgumentType {
        string_type: StringType::QuotablePhrase,
    }
}

/// `greedyString()`: the rest of the input.
pub fn greedy_string() -> StringArgumentType {
    StringArgumentType {
        string_type: StringType::GreedyPhrase,
    }
}

impl StringArgumentType {
    /// The flavour.
    pub fn string_type(self) -> StringType {
        self.string_type
    }

    /// Parses a string of this flavour.
    pub fn parse_value(self, reader: &mut StringReader) -> Result<String, CommandSyntaxError> {
        match self.string_type {
            StringType::GreedyPhrase => {
                let text = reader.remaining();
                reader.set_cursor(reader.total_length());
                Ok(text)
            }
            StringType::SingleWord => Ok(reader.read_unquoted_string()),
            StringType::QuotablePhrase => reader.read_string(),
        }
    }
}

impl fmt::Display for StringArgumentType {
    /// Brigadier's `toString`: always `string()`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("string()")
    }
}

impl<S> ArgumentType<S> for StringArgumentType {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_value(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        self.string_type.examples()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 split `brigadier:string` into one parser per flavour, without properties.
        let name = match self.string_type {
            StringType::SingleWord => "minecraft:word",
            StringType::QuotablePhrase => "minecraft:quoted_string",
            StringType::GreedyPhrase => "minecraft:greedy_string",
        };
        Some(ArgumentWire::new(name))
    }
}

/// Reads a string argument (`StringArgumentType.getString`).
pub fn get_string<S>(context: &CommandContext<S>, name: &str) -> Result<String, ArgumentError> {
    context.argument::<String>(name).cloned()
}

/// Quotes `input` with `"` (escaping `\` and `"`) unless every character may appear in an
/// unquoted string (`StringArgumentType.escapeIfRequired`).
pub fn escape_if_required(input: &str) -> String {
    if input
        .encode_utf16()
        .all(StringReader::is_allowed_in_unquoted_string)
    {
        return input.to_owned();
    }
    let mut result = String::with_capacity(input.len() + 2);
    result.push('"');
    for c in input.chars() {
        if c == '\\' || c == '"' {
            result.push('\\');
        }
        result.push(c);
    }
    result.push('"');
    result
}
