//! SNBT ("stringified NBT"): the text form of NBT that commands accept, with the 26.3 grammar.
//!
//! The grammar is vanilla's packrat grammar (typed numbers with `b`/`s`/`l`/`f`/`d` and signed
//! or unsigned `sb`/`ub`... suffixes, hexadecimal `0x` and binary `0b` integers, `_` digit
//! separators, single- and double-quoted strings with escapes, unquoted strings, `true` and
//! `false`, compounds, lists, `[B;...]`/`[I;...]`/`[L;...]` arrays and the built-in operations
//! `bool(x)` and `uuid(s)`). JSON is a subset of it.
//!
//! The parser mirrors how vanilla reports failures: every terminal that does not match stores
//! an error at its position, errors at positions before the furthest one are discarded, and
//! the first error stored at the furthest position is the one reported (vanilla's
//! `ErrorCollector.LongestOnly`). Whitespace is skipped before every terminal, number run,
//! and unquoted string, exactly where vanilla skips it (so `- 5` is the integer `-5`, but
//! whitespace inside quoted strings is content).
//!
//! Positions are UTF-16 code unit indices, as in Brigadier, because commands report them that
//! way. Errors carry vanilla's translation keys ([`SnbtErrorKind::translation_key`]).
//!
//! # Differences from vanilla
//!
//! * Named escapes (`\N{name}`) need Java's Unicode character name table; they always fail
//!   with `snbt.parser.invalid_character_name`.
//! * Strings are Rust strings: a lone surrogate produced by an escape (`\uD800`) becomes
//!   U+FFFD.
//! * Nesting deeper than [`MAX_DEPTH`] compounds/lists/operations fails with
//!   [`SnbtErrorKind::TooDeep`] (vanilla would overflow its stack).
//! * Lists keep elements of different types as they are ([`Tag::List`]); vanilla's list tag
//!   accepts them too and wraps them when writing.

use crate::{Compound, MAX_DEPTH, Tag};

/// What went wrong while parsing SNBT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnbtErrorKind {
    /// A grammar error with a vanilla translation key (`snbt.parser.*`) and, for some keys,
    /// one argument.
    Grammar {
        /// The translation key, e.g. `snbt.parser.invalid_string_contents`.
        key: &'static str,
        /// The single argument of the key, if it has one.
        arg: Option<String>,
    },
    /// Brigadier's "Expected literal %s" (`argument.literal.incorrect`): a terminal character
    /// was expected; alternatives are joined with `|`, e.g. `u|U`.
    LiteralIncorrect(String),
    /// Input left after a complete value (`argument.nbt.trailing`).
    TrailingData,
    /// The value is not a compound where one is required (`argument.nbt.expected.compound`).
    ExpectedCompound,
    /// Nesting deeper than [`MAX_DEPTH`] (no vanilla key; reported as
    /// `snbt.parser.too_deep`).
    TooDeep,
}

impl SnbtErrorKind {
    /// The vanilla translation key of the error.
    pub fn translation_key(&self) -> &'static str {
        match self {
            Self::Grammar { key, .. } => key,
            Self::LiteralIncorrect(_) => "argument.literal.incorrect",
            Self::TrailingData => "argument.nbt.trailing",
            Self::ExpectedCompound => "argument.nbt.expected.compound",
            Self::TooDeep => "snbt.parser.too_deep",
        }
    }

    /// The arguments of the translation key, in order.
    pub fn args(&self) -> Vec<String> {
        match self {
            Self::Grammar { arg, .. } => arg.iter().cloned().collect(),
            Self::LiteralIncorrect(expected) => vec![expected.clone()],
            Self::TrailingData | Self::ExpectedCompound | Self::TooDeep => Vec::new(),
        }
    }
}

/// An SNBT parse failure at a position (UTF-16 code units from the start of the input).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} at position {cursor}", kind.translation_key())]
pub struct SnbtError {
    /// What went wrong.
    pub kind: SnbtErrorKind,
    /// Where, in UTF-16 code units.
    pub cursor: usize,
}

/// A tag as text (`Tag.toString()` through vanilla's `StringTagVisitor`):
/// compound entries sorted by key, keys unquoted when they match
/// `[A-Za-z._]+[A-Za-z0-9._+-]*` and are not `true`/`false`, strings always
/// quoted, numbers suffixed by type, arrays in their typed forms.
pub fn tag_to_string(tag: &Tag) -> String {
    let mut out = String::new();
    write_tag(&mut out, tag);
    out
}

fn write_tag(out: &mut String, tag: &Tag) {
    match tag {
        Tag::Byte(value) => {
            out.push_str(&value.to_string());
            out.push('b');
        }
        Tag::Short(value) => {
            out.push_str(&value.to_string());
            out.push('s');
        }
        Tag::Int(value) => out.push_str(&value.to_string()),
        Tag::Long(value) => {
            out.push_str(&value.to_string());
            out.push('L');
        }
        Tag::Float(value) => {
            out.push_str(&java_float(*value));
            out.push('f');
        }
        Tag::Double(value) => {
            out.push_str(&java_double(*value));
            out.push('d');
        }
        Tag::ByteArray(values) => {
            out.push_str("[B;");
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&value.to_string());
                out.push('B');
            }
            out.push(']');
        }
        Tag::IntArray(values) => {
            out.push_str("[I;");
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&value.to_string());
            }
            out.push(']');
        }
        Tag::LongArray(values) => {
            out.push_str("[L;");
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&value.to_string());
                out.push('L');
            }
            out.push(']');
        }
        Tag::String(text) => write_quoted(out, text),
        Tag::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_tag(out, item);
            }
            out.push(']');
        }
        Tag::Compound(compound) => {
            let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (key, value)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_key(out, key);
                out.push(':');
                write_tag(out, value);
            }
            out.push('}');
        }
    }
}

/// A compound key (`StringTagVisitor.handleKeyEscape`).
fn write_key(out: &mut String, key: &str) {
    if is_bare_key(key) {
        out.push_str(key);
    } else {
        write_quoted(out, key);
    }
}

/// Whether a key may stand unquoted: not a boolean word in any case, starting with a letter,
/// a dot or an underscore, and going on with those, digits, pluses and minuses.
fn is_bare_key(key: &str) -> bool {
    let boolean = ["true", "false"]
        .iter()
        .any(|word| key.eq_ignore_ascii_case(word));
    !boolean
        && key.starts_with(|c: char| c.is_ascii_alphabetic() || "._".contains(c))
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// A quoted string (`StringTag.quoteAndEscape`): the quote is the opposite
/// of the first quote character seen, backslashes and control characters
/// are escaped.
fn write_quoted(out: &mut String, text: &str) {
    let mut quote = '"';
    for c in text.chars() {
        if c == '"' || c == '\'' {
            quote = if c == '"' { '\'' } else { '"' };
            break;
        }
    }
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if c < ' ' => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                let code = c as u32;
                out.push('\\');
                out.push('x');
                #[allow(clippy::cast_possible_truncation)]
                let hi = (code >> 4) as u8;
                #[allow(clippy::cast_possible_truncation)]
                let lo = (code & 0xF) as u8;
                out.push(char::from(HEX[usize::from(hi)]));
                out.push(char::from(HEX[usize::from(lo)]));
            }
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
}

/// Java's `Float.toString` (shortest round-trip digits, plain notation for
/// `10^-3 <= |v| < 10^7`, scientific outside it).
fn java_float(value: f32) -> String {
    java_float_format(f64::from(value), true)
}

/// Java's `Double.toString`.
fn java_double(value: f64) -> String {
    java_float_format(value, false)
}

fn java_float_format(value: f64, _float: bool) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    let magnitude = value.abs();
    if (1e-3..1e7).contains(&magnitude) {
        let plain = format!("{value}");
        if plain.contains('.') {
            plain
        } else {
            format!("{plain}.0")
        }
    } else {
        // Rust's LowerExp gives the shortest digits; rebuild Java's mantissa.
        let scientific = format!("{value:e}");
        let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
        let negative = mantissa.starts_with('-');
        let digits: String = mantissa
            .chars()
            .filter(|c| *c != '.' && *c != '-')
            .collect();
        let mut chars = digits.chars();
        let first = chars.next().unwrap_or('0');
        let rest: String = chars.collect();
        format!(
            "{}{}.{}E{}",
            if negative { "-" } else { "" },
            first,
            if rest.is_empty() { "0" } else { &rest },
            exponent
        )
    }
}

/// Parses a whole SNBT document (vanilla's `TagParser.parseFully`): trailing whitespace is
/// allowed, anything else after the value is [`SnbtErrorKind::TrailingData`].
pub fn parse(input: &str) -> Result<Tag, SnbtError> {
    let units: Vec<u16> = input.encode_utf16().collect();
    let (tag, mut end) = parse_prefix(&units, 0)?;
    while end < units.len() && is_whitespace(units[end]) {
        end += 1;
    }
    if end < units.len() {
        return Err(SnbtError {
            kind: SnbtErrorKind::TrailingData,
            cursor: end,
        });
    }
    Ok(tag)
}

/// Parses one SNBT value starting at `start` in `units` (vanilla's `parseAsArgument`) and
/// returns it with the position just after it; what follows is left alone.
pub fn parse_prefix(units: &[u16], start: usize) -> Result<(Tag, usize), SnbtError> {
    let mut parser = Parser::new(units, start);
    match parser.literal() {
        Some(tag) => Ok((tag, parser.pos)),
        None => Err(parser.error()),
    }
}

/// Like [`parse_prefix`] but the value must be a compound (vanilla's
/// `parseCompoundAsArgument`); otherwise [`SnbtErrorKind::ExpectedCompound`] at the end of the
/// value.
pub fn parse_compound_prefix(units: &[u16], start: usize) -> Result<(Compound, usize), SnbtError> {
    match parse_prefix(units, start)? {
        (Tag::Compound(compound), end) => Ok((compound, end)),
        (_, end) => Err(SnbtError {
            kind: SnbtErrorKind::ExpectedCompound,
            cursor: end,
        }),
    }
}

/// Completion candidates for SNBT starting at `start` (vanilla's `parseForSuggestions`): the
/// position where they apply and the candidate texts (the terminals expected at the furthest
/// position reached, and the built-in names where an unquoted string may not start).
pub fn suggestions(units: &[u16], start: usize) -> (usize, Vec<String>) {
    let mut parser = Parser::new(units, start);
    if parser.literal().is_some() {
        let end = parser.pos;
        parser.errors.finish(end);
    }
    let Some(cursor) = parser.errors.last else {
        return (start, Vec::new());
    };
    let mut out = Vec::new();
    for (_, suggest) in &parser.errors.entries {
        match suggest {
            Suggest::None => {}
            Suggest::Literal(expected) => out.extend(expected.split('|').map(str::to_owned)),
            Suggest::Builtins => {
                out.extend(["false", "true", "bool", "uuid"].map(str::to_owned));
            }
        }
    }
    (cursor, out)
}

/// Java's `Character.isWhitespace` for one UTF-16 unit.
fn is_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000D
            | 0x001C..=0x0020
            | 0x1680
            | 0x2000..=0x2006
            | 0x2008..=0x200A
            | 0x2028
            | 0x2029
            | 0x205F
            | 0x3000
    )
}

/// Brigadier's unquoted string characters: `0-9 A-Z a-z _ - . +`.
fn is_unquoted(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A | 0x5F | 0x2D | 0x2E | 0x2B)
}

fn can_start_number(unit: u16) -> bool {
    matches!(unit, 0x2B | 0x2D | 0x2E | 0x30..=0x39)
}

fn is_binary(unit: u16) -> bool {
    matches!(unit, 0x30 | 0x31 | 0x5F)
}

fn is_decimal(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x5F)
}

fn is_hex_digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66)
}

fn is_hex_numeral(unit: u16) -> bool {
    is_hex_digit(unit) || unit == 0x5F
}

fn grammar(key: &'static str) -> SnbtErrorKind {
    SnbtErrorKind::Grammar { key, arg: None }
}

fn grammar_arg(key: &'static str, arg: impl Into<String>) -> SnbtErrorKind {
    SnbtErrorKind::Grammar {
        key,
        arg: Some(arg.into()),
    }
}

const UNDERSCORE_NOT_ALLOWED: &str = "snbt.parser.underscore_not_allowed";

/// Suggestions attached to a stored error.
#[derive(Debug, Clone, Copy)]
enum Suggest {
    None,
    /// The characters of a terminal (`a` or `a|b`).
    Literal(&'static str),
    /// `true`, `false` and the built-in operation names.
    Builtins,
}

/// Vanilla's `ErrorCollector.LongestOnly`.
#[derive(Debug, Default)]
struct Errors {
    last: Option<usize>,
    entries: Vec<(SnbtErrorKind, Suggest)>,
}

impl Errors {
    fn store(&mut self, cursor: usize, kind: SnbtErrorKind, suggest: Suggest) {
        if self.last.is_none_or(|last| cursor > last) {
            self.last = Some(cursor);
            self.entries.clear();
        }
        if self.last == Some(cursor) {
            self.entries.push((kind, suggest));
        }
    }

    fn finish(&mut self, cursor: usize) {
        if self.last.is_none_or(|last| cursor > last) {
            self.last = Some(cursor);
            self.entries.clear();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    Plus,
    Minus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Binary,
    Decimal,
    Hex,
}

impl Base {
    const fn radix(self) -> u32 {
        match self {
            Self::Binary => 2,
            Self::Decimal => 10,
            Self::Hex => 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntType {
    Byte,
    Short,
    Int,
    Long,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatType {
    Float,
    Double,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct IntSuffix {
    /// `Some(true)` for `s?`, `Some(false)` for `u?`.
    signed: Option<bool>,
    ty: Option<IntType>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IntegerLiteral {
    sign: Sign,
    base: Base,
    digits: String,
    suffix: IntSuffix,
}

/// An integer value of a given NBT type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
}

impl IntValue {
    fn tag(self) -> Tag {
        match self {
            Self::Byte(v) => Tag::Byte(v),
            Self::Short(v) => Tag::Short(v),
            Self::Int(v) => Tag::Int(v),
            Self::Long(v) => Tag::Long(v),
        }
    }

    fn as_i64(self) -> i64 {
        match self {
            Self::Byte(v) => v.into(),
            Self::Short(v) => v.into(),
            Self::Int(v) => v.into(),
            Self::Long(v) => v,
        }
    }
}

/// Java's `NumberFormatException.forInputString(s, radix)` text.
fn for_input_string(text: &str, radix: u32) -> String {
    if radix == 10 {
        format!("For input string: \"{text}\"")
    } else {
        format!("For input string: \"{text}\" under radix {radix}")
    }
}

impl IntegerLiteral {
    /// `IntegerLiteral.create(ops, type)`: the value with Java's parsing rules and messages.
    fn create(&self, ty: IntType) -> Result<IntValue, SnbtErrorKind> {
        let signed = self.suffix.signed.unwrap_or(self.base == Base::Decimal);
        if !signed && self.sign == Sign::Minus {
            return Err(grammar("snbt.parser.expected_non_negative_number"));
        }
        let digits: String = self.digits.chars().filter(|c| *c != '_').collect();
        let radix = self.base.radix();
        let text = if self.sign == Sign::Minus {
            format!("-{digits}")
        } else {
            digits.clone()
        };
        // The magnitude; `None` when it does not even fit in 128 bits.
        let magnitude = u128::from_str_radix(&digits, radix).ok();
        let failure = |message: String| grammar_arg("snbt.parser.number_parse_failure", message);
        if signed {
            let value = magnitude
                .and_then(|m| i128::try_from(m).ok())
                .map(|m| if self.sign == Sign::Minus { -m } else { m });
            let int = value.and_then(|v| i32::try_from(v).ok());
            let out_of_range = || {
                failure(format!(
                    "Value out of range. Value:\"{text}\" Radix:{radix}"
                ))
            };
            match ty {
                IntType::Byte => {
                    let int = int.ok_or_else(|| failure(for_input_string(&text, radix)))?;
                    i8::try_from(int)
                        .map(IntValue::Byte)
                        .map_err(|_| out_of_range())
                }
                IntType::Short => {
                    let int = int.ok_or_else(|| failure(for_input_string(&text, radix)))?;
                    i16::try_from(int)
                        .map(IntValue::Short)
                        .map_err(|_| out_of_range())
                }
                IntType::Int => int
                    .map(IntValue::Int)
                    .ok_or_else(|| failure(for_input_string(&text, radix))),
                IntType::Long => value
                    .and_then(|v| i64::try_from(v).ok())
                    .map(IntValue::Long)
                    .ok_or_else(|| failure(for_input_string(&text, radix))),
            }
        } else {
            match ty {
                IntType::Byte | IntType::Short => {
                    let int = magnitude
                        .and_then(|m| i32::try_from(m).ok())
                        .ok_or_else(|| failure(for_input_string(&text, radix)))?;
                    let bits = if ty == IntType::Byte { 8 } else { 16 };
                    if int >> bits != 0 {
                        return Err(failure(format!("out of range: {int}")));
                    }
                    // In range by the check above; the unsigned bit pattern is the point here.
                    Ok(if ty == IntType::Byte {
                        IntValue::Byte(u8::try_from(int).unwrap_or(0).cast_signed())
                    } else {
                        IntValue::Short(u16::try_from(int).unwrap_or(0).cast_signed())
                    })
                }
                IntType::Int => {
                    let Some(m) = magnitude.filter(|m| *m <= u128::from(i64::MAX as u64)) else {
                        return Err(failure(for_input_string(&text, radix)));
                    };
                    let value = u32::try_from(m).map_err(|_| {
                        failure(format!(
                            "String value {text} exceeds range of unsigned int."
                        ))
                    })?;
                    Ok(IntValue::Int(value.cast_signed()))
                }
                IntType::Long => {
                    let value = magnitude
                        .and_then(|m| u64::try_from(m).ok())
                        .ok_or_else(|| {
                            failure(format!(
                                "String value {text} exceeds range of unsigned long."
                            ))
                        })?;
                    Ok(IntValue::Long(value.cast_signed()))
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrayPrefix {
    Byte,
    Int,
    Long,
}

impl ArrayPrefix {
    /// The element type for an entry suffix, or `None` when not allowed in this array.
    fn element_type(self, suffix: Option<IntType>) -> Option<IntType> {
        let Some(ty) = suffix else {
            return Some(match self {
                Self::Byte => IntType::Byte,
                Self::Int => IntType::Int,
                Self::Long => IntType::Long,
            });
        };
        let allowed = match self {
            Self::Byte => ty == IntType::Byte,
            Self::Int => matches!(ty, IntType::Int | IntType::Byte | IntType::Short),
            Self::Long => true,
        };
        allowed.then_some(ty)
    }
}

struct Parser<'a> {
    s: &'a [u16],
    pos: usize,
    errors: Errors,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a [u16], start: usize) -> Self {
        Self {
            s,
            pos: start.min(s.len()),
            errors: Errors::default(),
            depth: 0,
        }
    }

    fn error(&self) -> SnbtError {
        let cursor = self.errors.last.unwrap_or(self.pos);
        let kind = self.errors.entries.first().map_or_else(
            || grammar("snbt.parser.expected_unquoted_string"),
            |(kind, _)| kind.clone(),
        );
        SnbtError { kind, cursor }
    }

    fn store(&mut self, cursor: usize, kind: SnbtErrorKind) {
        self.errors.store(cursor, kind, Suggest::None);
    }

    fn peek(&self) -> Option<u16> {
        self.s.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(is_whitespace) {
            self.pos += 1;
        }
    }

    /// A terminal of one or two characters (`"a"` or `"a|b"`), whitespace skipped first.
    /// Restores the position when it does not match.
    fn lit(&mut self, expected: &'static str) -> bool {
        let save = self.pos;
        self.skip_ws();
        let mark = self.pos;
        let bytes = expected.as_bytes();
        let accepts = |unit: u16| {
            unit == u16::from(bytes[0]) || (bytes.len() == 3 && unit == u16::from(bytes[2]))
        };
        if self.peek().is_some_and(accepts) {
            self.pos += 1;
            return true;
        }
        self.errors.store(
            mark,
            SnbtErrorKind::LiteralIncorrect(expected.to_owned()),
            Suggest::Literal(expected),
        );
        self.pos = save;
        false
    }

    /// A silent look-ahead: whether the next non-whitespace unit satisfies `test`.
    fn looking_at(&self, test: impl Fn(u16) -> bool) -> bool {
        let mut pos = self.pos;
        while self.s.get(pos).copied().is_some_and(is_whitespace) {
            pos += 1;
        }
        self.s.get(pos).copied().is_some_and(test)
    }

    fn text(&self, start: usize, end: usize) -> String {
        String::from_utf16_lossy(&self.s[start..end])
    }

    /// `NumberRunParseRule`: a run of digits (and `_`, not at either end).
    fn numeral(&mut self, accept: fn(u16) -> bool, no_value: &'static str) -> Option<String> {
        let save = self.pos;
        self.skip_ws();
        let start = self.pos;
        let mut end = start;
        while self.s.get(end).copied().is_some_and(accept) {
            end += 1;
        }
        if end == start {
            self.store(start, grammar(no_value));
            self.pos = save;
            return None;
        }
        if self.s[start] == u16::from(b'_') || self.s[end - 1] == u16::from(b'_') {
            self.store(start, grammar(UNDERSCORE_NOT_ALLOWED));
            self.pos = save;
            return None;
        }
        self.pos = end;
        Some(self.text(start, end))
    }

    fn decimal(&mut self) -> Option<String> {
        self.numeral(is_decimal, "snbt.parser.expected_decimal_numeral")
    }

    fn sign(&mut self) -> Option<Sign> {
        if self.lit("+") {
            Some(Sign::Plus)
        } else if self.lit("-") {
            Some(Sign::Minus)
        } else {
            None
        }
    }

    fn type_letter(&mut self) -> Option<IntType> {
        if self.lit("b|B") {
            Some(IntType::Byte)
        } else if self.lit("s|S") {
            Some(IntType::Short)
        } else if self.lit("i|I") {
            Some(IntType::Int)
        } else if self.lit("l|L") {
            Some(IntType::Long)
        } else {
            None
        }
    }

    fn integer_suffix(&mut self) -> Option<IntSuffix> {
        let save = self.pos;
        if self.lit("u|U") {
            if let Some(ty) = self.type_letter() {
                return Some(IntSuffix {
                    signed: Some(false),
                    ty: Some(ty),
                });
            }
            self.pos = save;
        }
        if self.lit("s|S") {
            if let Some(ty) = self.type_letter() {
                return Some(IntSuffix {
                    signed: Some(true),
                    ty: Some(ty),
                });
            }
            self.pos = save;
        }
        self.type_letter().map(|ty| IntSuffix {
            signed: None,
            ty: Some(ty),
        })
    }

    fn integer_literal(&mut self) -> Option<IntegerLiteral> {
        let save = self.pos;
        let sign = self.sign().unwrap_or(Sign::Plus);
        let (base, digits) = 'number: {
            if self.lit("0") {
                // Cut: no plain decimal alternative once a leading zero was read.
                let mark = self.pos;
                if self.lit("x|X") {
                    // Cut: no other alternative after `0x`.
                    if let Some(digits) =
                        self.numeral(is_hex_numeral, "snbt.parser.expected_hex_numeral")
                    {
                        break 'number (Base::Hex, digits);
                    }
                    self.pos = save;
                    return None;
                }
                if self.lit("b|B") {
                    if let Some(digits) =
                        self.numeral(is_binary, "snbt.parser.expected_binary_numeral")
                    {
                        break 'number (Base::Binary, digits);
                    }
                    self.pos = mark;
                }
                if self.decimal().is_some() {
                    self.store(self.pos, grammar("snbt.parser.leading_zero_not_allowed"));
                    self.pos = save;
                    return None;
                }
                break 'number (Base::Decimal, "0".to_owned());
            }
            let Some(digits) = self.decimal() else {
                self.pos = save;
                return None;
            };
            (Base::Decimal, digits)
        };
        let suffix = self.integer_suffix().unwrap_or_default();
        Some(IntegerLiteral {
            sign,
            base,
            digits,
            suffix,
        })
    }

    fn exponent(&mut self) -> Option<(Sign, String)> {
        let save = self.pos;
        if !self.lit("e|E") {
            return None;
        }
        let sign = self.sign().unwrap_or(Sign::Plus);
        if let Some(digits) = self.decimal() {
            Some((sign, digits))
        } else {
            self.pos = save;
            None
        }
    }

    fn float_suffix(&mut self) -> Option<FloatType> {
        if self.lit("f|F") {
            Some(FloatType::Float)
        } else if self.lit("d|D") {
            Some(FloatType::Double)
        } else {
            None
        }
    }

    fn float_literal(&mut self) -> Option<Tag> {
        let save = self.pos;
        let sign = self.sign().unwrap_or(Sign::Plus);
        let after_sign = self.pos;
        let mut whole = None;
        let mut fraction = None;
        let mut exponent = None;
        let mut suffix = None;
        let matched = 'alternatives: {
            if let Some(digits) = self.decimal() {
                if self.lit(".") {
                    whole = Some(digits);
                    fraction = self.decimal();
                    exponent = self.exponent();
                    suffix = self.float_suffix();
                    break 'alternatives true;
                }
                self.pos = after_sign;
            }
            if self.lit(".") {
                // Cut: a leading `.` must be followed by the fraction.
                let Some(digits) = self.decimal() else {
                    break 'alternatives false;
                };
                fraction = Some(digits);
                exponent = self.exponent();
                suffix = self.float_suffix();
                break 'alternatives true;
            }
            if let Some(digits) = self.decimal() {
                if let Some(exp) = self.exponent() {
                    whole = Some(digits);
                    exponent = Some(exp);
                    suffix = self.float_suffix();
                    break 'alternatives true;
                }
                self.pos = after_sign;
            }
            if let Some(digits) = self.decimal() {
                let exp = self.exponent();
                if let Some(ty) = self.float_suffix() {
                    whole = Some(digits);
                    exponent = exp;
                    suffix = Some(ty);
                    break 'alternatives true;
                }
                self.pos = after_sign;
            }
            false
        };
        if !matched {
            self.pos = save;
            return None;
        }
        let clean = |text: &str| text.chars().filter(|c| *c != '_').collect::<String>();
        let mut contents = String::new();
        if sign == Sign::Minus {
            contents.push('-');
        }
        if let Some(whole) = &whole {
            contents.push_str(&clean(whole));
        }
        if let Some(fraction) = &fraction {
            contents.push('.');
            contents.push_str(&clean(fraction));
        }
        if let Some((exp_sign, digits)) = &exponent {
            contents.push('e');
            if *exp_sign == Sign::Minus {
                contents.push('-');
            }
            contents.push_str(&clean(digits));
        }
        let result = match suffix {
            Some(FloatType::Float) => contents
                .parse::<f32>()
                .ok()
                .map(|v| (v.is_finite(), Tag::Float(v))),
            None | Some(FloatType::Double) => contents
                .parse::<f64>()
                .ok()
                .map(|v| (v.is_finite(), Tag::Double(v))),
        };
        match result {
            Some((true, tag)) => Some(tag),
            Some((false, _)) => {
                self.store(self.pos, grammar("snbt.parser.infinity_not_allowed"));
                self.pos = save;
                None
            }
            None => {
                self.store(
                    self.pos,
                    grammar_arg(
                        "snbt.parser.number_parse_failure",
                        for_input_string(&contents, 10),
                    ),
                );
                self.pos = save;
                None
            }
        }
    }

    /// `GreedyPredicateParseRule(min 1)` over the characters other than quotes and `\`.
    fn plain_chunk(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut end = start;
        while self
            .s
            .get(end)
            .is_some_and(|u| !matches!(*u, 0x22 | 0x27 | 0x5C))
        {
            end += 1;
        }
        if end == start {
            self.store(start, grammar("snbt.parser.invalid_string_contents"));
            return None;
        }
        self.pos = end;
        Some(end)
    }

    /// `n` hex digits exactly (no whitespace skipping).
    fn hex_escape(&mut self, size: usize) -> Option<u32> {
        let start = self.pos;
        let mut end = start;
        while end - start < size && self.s.get(end).copied().is_some_and(is_hex_digit) {
            end += 1;
        }
        if end - start < size {
            self.store(
                start,
                grammar_arg("snbt.parser.expected_hex_escape", size.to_string()),
            );
            return None;
        }
        self.pos = end;
        u32::from_str_radix(&self.text(start, end), 16).ok()
    }

    fn escape(&mut self) -> Option<Vec<u16>> {
        const SIMPLE: [(&str, u16); 9] = [
            ("b", 0x08),
            ("s", 0x20),
            ("t", 0x09),
            ("n", 0x0A),
            ("f", 0x0C),
            ("r", 0x0D),
            ("\\", 0x5C),
            ("'", 0x27),
            ("\"", 0x22),
        ];
        for (letter, unit) in SIMPLE {
            if self.lit(letter) {
                return Some(vec![unit]);
            }
        }
        let save = self.pos;
        for (letter, size) in [("x", 2), ("u", 4), ("U", 8)] {
            if self.lit(letter) {
                if let Some(code_point) = self.hex_escape(size) {
                    if code_point > 0x10_FFFF {
                        self.store(
                            self.pos,
                            grammar_arg(
                                "snbt.parser.invalid_codepoint",
                                format!("U+{code_point:08X}"),
                            ),
                        );
                        self.pos = save;
                        return None;
                    }
                    return Some(code_point_units(code_point));
                }
                self.pos = save;
            }
        }
        if self.lit("N") {
            if self.lit("{") && self.unicode_name() && self.lit("}") {
                // Java's character name table is not available.
                self.store(self.pos, grammar("snbt.parser.invalid_character_name"));
            }
            self.pos = save;
        }
        None
    }

    /// `[-a-zA-Z0-9 ]+` at the cursor (no whitespace skipping).
    fn unicode_name(&mut self) -> bool {
        let start = self.pos;
        let mut end = start;
        while self
            .s
            .get(end)
            .is_some_and(|u| matches!(*u, 0x2D | 0x20 | 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A))
        {
            end += 1;
        }
        if end == start {
            self.store(start, grammar("snbt.parser.invalid_character_name"));
            return false;
        }
        self.pos = end;
        true
    }

    /// The chunks of a quoted string's contents; `quote` is the delimiter (the other quote is
    /// plain content).
    fn string_chunks(&mut self, quote: u16) -> Vec<u16> {
        let other: &'static str = if quote == 0x22 { "'" } else { "\"" };
        let mut out = Vec::new();
        loop {
            let mark = self.pos;
            if let Some(end) = self.plain_chunk() {
                out.extend_from_slice(&self.s[mark..end]);
                continue;
            }
            if self.lit("\\") {
                if let Some(units) = self.escape() {
                    out.extend(units);
                    continue;
                }
                self.pos = mark;
            }
            if self.lit(other) {
                out.push(u16::from(other.as_bytes()[0]));
                continue;
            }
            self.pos = mark;
            return out;
        }
    }

    fn quoted_string(&mut self) -> Option<String> {
        let save = self.pos;
        if self.lit("\"") {
            // Cut: a `"` commits to a double-quoted string.
            let contents = self.string_chunks(0x22);
            if self.lit("\"") {
                return Some(String::from_utf16_lossy(&contents));
            }
            self.pos = save;
            return None;
        }
        if self.lit("'") {
            let contents = self.string_chunks(0x27);
            if self.lit("'") {
                return Some(String::from_utf16_lossy(&contents));
            }
            self.pos = save;
        }
        None
    }

    /// `UnquotedStringParseRule(min 1)`.
    fn unquoted_string(&mut self) -> Option<String> {
        let save = self.pos;
        self.skip_ws();
        let start = self.pos;
        let mut end = start;
        while self.s.get(end).copied().is_some_and(is_unquoted) {
            end += 1;
        }
        if end == start {
            self.store(start, grammar("snbt.parser.expected_unquoted_string"));
            self.pos = save;
            return None;
        }
        self.pos = end;
        Some(self.text(start, end))
    }

    /// `repeatedWithTrailingSeparator(element, ',')`.
    fn separated<T>(&mut self, element: fn(&mut Self) -> Option<T>) -> Vec<T> {
        let mut out = Vec::new();
        loop {
            let before_separator = self.pos;
            if !out.is_empty() && !self.lit(",") {
                self.pos = before_separator;
                break;
            }
            let after_separator = self.pos;
            if let Some(value) = element(self) {
                out.push(value);
            } else {
                self.pos = after_separator;
                break;
            }
        }
        out
    }

    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.store(self.pos, SnbtErrorKind::TooDeep);
            return false;
        }
        self.depth += 1;
        true
    }

    fn unquoted_or_builtin(&mut self) -> Option<Tag> {
        let save = self.pos;
        let contents = self.unquoted_string()?;
        let mark = self.pos;
        let mut arguments = None;
        if self.lit("(") {
            if !self.enter() {
                self.pos = save;
                return None;
            }
            let list = self.separated(Self::literal);
            self.depth -= 1;
            if self.lit(")") {
                arguments = Some(list);
            } else {
                self.pos = mark;
            }
        }
        let first = contents.encode_utf16().next();
        if first.is_none_or(can_start_number) {
            self.errors.store(
                self.pos,
                grammar("snbt.parser.invalid_unquoted_start"),
                Suggest::Builtins,
            );
            self.pos = save;
            return None;
        }
        if let Some(arguments) = arguments {
            let result = match (contents.as_str(), arguments.as_slice()) {
                ("bool", [argument]) => bool_operation(argument),
                ("uuid", [argument]) => uuid_operation(argument),
                _ => Err(grammar_arg(
                    "snbt.parser.no_such_operation",
                    format!("{contents}/{}", arguments.len()),
                )),
            };
            return match result {
                Ok(tag) => Some(tag),
                Err(kind) => {
                    self.store(self.pos, kind);
                    self.pos = save;
                    None
                }
            };
        }
        Some(if contents.eq_ignore_ascii_case("true") {
            Tag::Byte(1)
        } else if contents.eq_ignore_ascii_case("false") {
            Tag::Byte(0)
        } else {
            Tag::String(contents)
        })
    }

    fn map_entry(&mut self) -> Option<(String, Tag)> {
        let save = self.pos;
        let key = match self.quoted_string() {
            Some(key) => key,
            None => self.unquoted_string()?,
        };
        if !self.lit(":") {
            self.pos = save;
            return None;
        }
        let Some(value) = self.literal() else {
            self.pos = save;
            return None;
        };
        if key.is_empty() {
            self.store(self.pos, grammar("snbt.parser.empty_key"));
            self.pos = save;
            return None;
        }
        Some((key, value))
    }

    fn map_literal(&mut self) -> Option<Tag> {
        let save = self.pos;
        if !self.lit("{") {
            return None;
        }
        if !self.enter() {
            self.pos = save;
            return None;
        }
        let entries = self.separated(Self::map_entry);
        self.depth -= 1;
        if !self.lit("}") {
            self.pos = save;
            return None;
        }
        let mut compound = Compound::new();
        for (key, value) in entries {
            compound.insert(key, value);
        }
        Some(Tag::Compound(compound))
    }

    fn array_prefix(&mut self) -> Option<ArrayPrefix> {
        if self.lit("B") {
            Some(ArrayPrefix::Byte)
        } else if self.lit("L") {
            Some(ArrayPrefix::Long)
        } else if self.lit("I") {
            Some(ArrayPrefix::Int)
        } else {
            None
        }
    }

    fn list_literal(&mut self) -> Option<Tag> {
        let save = self.pos;
        if !self.lit("[") {
            return None;
        }
        if !self.enter() {
            self.pos = save;
            return None;
        }
        let after_bracket = self.pos;
        let mut array = None;
        if let Some(prefix) = self.array_prefix() {
            if self.lit(";") {
                array = Some((prefix, self.separated(Self::integer_literal)));
            } else {
                self.pos = after_bracket;
            }
        }
        let list = if array.is_none() {
            self.separated(Self::literal)
        } else {
            Vec::new()
        };
        self.depth -= 1;
        if !self.lit("]") {
            self.pos = save;
            return None;
        }
        let Some((prefix, entries)) = array else {
            return Some(Tag::List(list));
        };
        let mut values = Vec::with_capacity(entries.len());
        for entry in &entries {
            let value = match prefix.element_type(entry.suffix.ty) {
                None => Err(grammar("snbt.parser.invalid_array_element_type")),
                Some(ty) => entry.create(ty),
            };
            match value {
                Ok(value) => values.push(value.as_i64()),
                Err(kind) => {
                    self.store(self.pos, kind);
                    self.pos = save;
                    return None;
                }
            }
        }
        // Narrowing to the array's element type is vanilla's `byteValue()`/`intValue()`.
        #[allow(clippy::cast_possible_truncation)]
        Some(match prefix {
            ArrayPrefix::Byte => Tag::ByteArray(values.iter().map(|v| *v as i8).collect()),
            ArrayPrefix::Int => Tag::IntArray(values.iter().map(|v| *v as i32).collect()),
            ArrayPrefix::Long => Tag::LongArray(values),
        })
    }

    /// The top rule: any SNBT value.
    fn literal(&mut self) -> Option<Tag> {
        let save = self.pos;
        if self.looking_at(can_start_number) {
            if let Some(tag) = self.float_literal() {
                return Some(tag);
            }
            if let Some(integer) = self.integer_literal() {
                return match integer.create(integer.suffix.ty.unwrap_or(IntType::Int)) {
                    Ok(value) => Some(value.tag()),
                    Err(kind) => {
                        self.store(self.pos, kind);
                        self.pos = save;
                        None
                    }
                };
            }
        }
        if self.looking_at(|u| u == 0x22 || u == 0x27) {
            return self.quoted_string().map(Tag::String);
        }
        if self.looking_at(|u| u == u16::from(b'{')) {
            return self.map_literal();
        }
        if self.looking_at(|u| u == u16::from(b'[')) {
            return self.list_literal();
        }
        self.unquoted_or_builtin()
    }
}

fn code_point_units(code_point: u32) -> Vec<u16> {
    if code_point < 0x1_0000 {
        // Below 0x10000 by the check above.
        #[allow(clippy::cast_possible_truncation)]
        return vec![code_point as u16];
    }
    let value = code_point - 0x1_0000;
    // Ten bits each.
    #[allow(clippy::cast_possible_truncation)]
    let (high, low) = ((value >> 10) as u16, (value & 0x3FF) as u16);
    vec![0xD800 | high, 0xDC00 | low]
}

/// `bool(x)`: a number (non-zero is true) as a boolean byte.
fn bool_operation(argument: &Tag) -> Result<Tag, SnbtErrorKind> {
    let value = match argument {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        // Only compared with zero.
        #[allow(clippy::cast_precision_loss)]
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(*v),
        Tag::Double(v) => *v,
        _ => return Err(grammar("snbt.parser.expected_number_or_boolean")),
    };
    Ok(Tag::Byte(i8::from(value != 0.0)))
}

/// `uuid(s)`: a UUID string as the four-int array vanilla stores UUIDs as.
fn uuid_operation(argument: &Tag) -> Result<Tag, SnbtErrorKind> {
    let error = || grammar("snbt.parser.expected_string_uuid");
    let Tag::String(text) = argument else {
        return Err(error());
    };
    let (most, least) = java_uuid_from_string(text).ok_or_else(error)?;
    // Splitting the 64-bit halves into their 32-bit words.
    #[allow(clippy::cast_possible_truncation)]
    Ok(Tag::IntArray(vec![
        (most >> 32) as i32,
        most as i32,
        (least >> 32) as i32,
        least as i32,
    ]))
}

/// Java's lenient `UUID.fromString`: five `-`-separated hexadecimal fields (each accepted by
/// `Long.parseLong(field, 16)`, so short fields and a leading sign are allowed), at most 36
/// characters. Returns the most and least significant halves.
pub fn java_uuid_from_string(text: &str) -> Option<(u64, u64)> {
    if text.encode_utf16().count() > 36 {
        return None;
    }
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let mut values = [0u64; 5];
    for (value, part) in values.iter_mut().zip(&parts) {
        // `i64::from_str_radix` accepts what `Long.parseLong` accepts for ASCII input.
        *value = i64::from_str_radix(part, 16).ok()?.cast_unsigned();
    }
    let most =
        ((values[0] & 0xFFFF_FFFF) << 32) | ((values[1] & 0xFFFF) << 16) | (values[2] & 0xFFFF);
    let least = ((values[3] & 0xFFFF) << 48) | (values[4] & 0xFFFF_FFFF_FFFF);
    Some((most, least))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(input: &str) -> Tag {
        parse(input).unwrap_or_else(|e| panic!("{input}: {e:?}"))
    }

    #[test]
    fn keys_are_bare_only_when_they_cannot_be_read_as_something_else() {
        let printed = |key: &str| {
            let mut out = String::new();
            write_key(&mut out, key);
            out
        };
        for key in ["a", "_1", ".x", "A.b_c+d-e", "truer", "falsely"] {
            assert_eq!(printed(key), key);
        }
        for key in [
            "", "true", "FALSE", "1a", "-a", "+a", "a b", "a:b", "é", "aé",
        ] {
            assert_eq!(printed(key), format!("\"{key}\""), "{key:?}");
        }
    }

    #[test]
    fn tags_print_like_vanilla() {
        // Compound entries sorted by key; strings always quoted; typed arrays.
        let mut compound = Compound::new();
        compound.insert("name", "Alex");
        compound.insert("id", Tag::IntArray(vec![1, -2, 3, -4]));
        compound.insert("hp", Tag::Short(20));
        compound.insert("big", 5_i64);
        compound.insert("flag", Tag::Byte(1));
        assert_eq!(
            tag_to_string(&Tag::Compound(compound)),
            "{big:5L,flag:1b,hp:20s,id:[I;1,-2,3,-4],name:\"Alex\"}"
        );
        assert_eq!(tag_to_string(&ok("[B;1b,-2B]")), "[B;1B,-2B]");
        assert_eq!(tag_to_string(&ok("[L;1L,2L]")), "[L;1L,2L]");
        assert_eq!(tag_to_string(&ok("[1,2]")), "[1,2]");
        assert_eq!(tag_to_string(&ok("1.5f")), "1.5f");
        assert_eq!(tag_to_string(&ok("1.5d")), "1.5d");
        assert_eq!(tag_to_string(&ok("2.0f")), "2.0f");
        // Keys that need quotes.
        let mut keyed = Compound::new();
        keyed.insert("true", 1i32);
        keyed.insert("a b", 2i32);
        keyed.insert("plain_key", 3i32);
        assert_eq!(
            tag_to_string(&Tag::Compound(keyed)),
            "{\"a b\":2,plain_key:3,\"true\":1}"
        );
        // Quote choice follows the first quote character inside.
        assert_eq!(tag_to_string(&Tag::String("it's".to_owned())), "\"it's\"");
        assert_eq!(
            tag_to_string(&Tag::String("say \"hi\"".to_owned())),
            "'say \"hi\"'"
        );
    }

    fn err(input: &str) -> (String, Vec<String>, usize) {
        let e = parse(input).expect_err(input);
        (e.kind.translation_key().to_owned(), e.kind.args(), e.cursor)
    }

    #[test]
    fn typed_numbers() {
        assert_eq!(ok("1b"), Tag::Byte(1));
        assert_eq!(ok("1s"), Tag::Short(1));
        assert_eq!(ok("1"), Tag::Int(1));
        assert_eq!(ok("1L"), Tag::Long(1));
        assert_eq!(ok("1.5"), Tag::Double(1.5));
        assert_eq!(ok("1.5f"), Tag::Float(1.5));
        assert_eq!(ok("2d"), Tag::Double(2.0));
        assert_eq!(ok("1e3"), Tag::Double(1000.0));
        assert_eq!(ok("1.e2"), Tag::Double(100.0));
        assert_eq!(ok(".5"), Tag::Double(0.5));
        assert_eq!(ok("-.5f"), Tag::Float(-0.5));
        assert_eq!(ok("1."), Tag::Double(1.0));
        assert_eq!(ok("0x1F"), Tag::Int(31));
        assert_eq!(ok("0xFFFFFFFF"), Tag::Int(-1));
        assert_eq!(ok("0b101"), Tag::Int(5));
        assert_eq!(ok("0b"), Tag::Byte(0));
        assert_eq!(ok("1_000"), Tag::Int(1000));
        assert_eq!(ok("-5sb"), Tag::Byte(-5));
        assert_eq!(ok("255ub"), Tag::Byte(-1));
        assert_eq!(ok("-0x1sb"), Tag::Byte(-1));
        assert_eq!(ok("- 5"), Tag::Int(-5));
        assert_eq!(ok("0"), Tag::Int(0));
        assert_eq!(ok("+7l"), Tag::Long(7));
        assert_eq!(ok("2147483647"), Tag::Int(i32::MAX));
        assert_eq!(ok("-2147483648"), Tag::Int(i32::MIN));
    }

    #[test]
    fn strings_and_builtins() {
        assert_eq!(ok("\"a b\""), Tag::String("a b".into()));
        assert_eq!(ok("'it'"), Tag::String("it".into()));
        assert_eq!(ok("'say \"hi\"'"), Tag::String("say \"hi\"".into()));
        assert_eq!(ok("\"it's\""), Tag::String("it's".into()));
        assert_eq!(ok("\"a\\nb\\t\\\\\\s\""), Tag::String("a\nb\t\\ ".into()));
        assert_eq!(
            ok("\"\\x41\\u00e9\\U0001F600\""),
            Tag::String("A\u{e9}\u{1F600}".into())
        );
        assert_eq!(ok("\"\""), Tag::String(String::new()));
        assert_eq!(ok("hello"), Tag::String("hello".into()));
        assert_eq!(
            ok("minecraft.foo_bar"),
            Tag::String("minecraft.foo_bar".into())
        );
        assert_eq!(ok("true"), Tag::Byte(1));
        assert_eq!(ok("FALSE"), Tag::Byte(0));
        assert_eq!(ok("bool(5)"), Tag::Byte(1));
        assert_eq!(ok("bool(0.0)"), Tag::Byte(0));
        assert_eq!(
            ok("uuid(\"dd12be42-52a9-4a91-a8a1-11c01849e498\")"),
            Tag::IntArray(vec![
                -585_974_206,
                1_386_826_385,
                -1_465_839_168,
                407_495_832
            ])
        );
        assert_eq!(ok("\"é😀\""), Tag::String("é😀".into()));
    }

    #[test]
    fn compounds_lists_and_arrays() {
        let tag = ok("{a:1b, \"b c\": [1, 2,], 'd':{}, e:[], f:[I;1,2b,3s], g:[B;], h:[L;1,2l]}");
        let Tag::Compound(c) = tag else { panic!() };
        assert_eq!(c.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(
            c.get("b c"),
            Some(&Tag::List(vec![Tag::Int(1), Tag::Int(2)]))
        );
        assert_eq!(c.get("d"), Some(&Tag::Compound(Compound::new())));
        assert_eq!(c.get("e"), Some(&Tag::List(Vec::new())));
        assert_eq!(c.get("f"), Some(&Tag::IntArray(vec![1, 2, 3])));
        assert_eq!(c.get("g"), Some(&Tag::ByteArray(Vec::new())));
        assert_eq!(c.get("h"), Some(&Tag::LongArray(vec![1, 2])));
        // Duplicate keys: the last value wins.
        let Tag::Compound(c) = ok("{a:1,a:2}") else {
            panic!()
        };
        assert_eq!(c.get("a"), Some(&Tag::Int(2)));
        // JSON is SNBT.
        let Tag::Compound(c) = ok(r#"{"text":"hi","bold":true,"extra":[{"text":"x"}]}"#) else {
            panic!()
        };
        assert_eq!(c.get("bold"), Some(&Tag::Byte(1)));
        // A list of a non-array starting with B.
        assert_eq!(ok("[Bob]"), Tag::List(vec![Tag::String("Bob".into())]));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion per vanilla error")]
    fn errors_have_vanilla_keys_and_positions() {
        assert_eq!(
            err("\"abc"),
            ("snbt.parser.invalid_string_contents".into(), vec![], 4)
        );
        assert_eq!(
            err("[B;1s]"),
            ("snbt.parser.invalid_array_element_type".into(), vec![], 6)
        );
        assert_eq!(
            err("-abc"),
            ("argument.literal.incorrect".into(), vec!["(".into()], 4)
        );
        assert_eq!(
            err("-"),
            ("snbt.parser.expected_decimal_numeral".into(), vec![], 1)
        );
        assert_eq!(
            err("{\"\":1}"),
            ("argument.literal.incorrect".into(), vec![".".into()], 5)
        );
        assert_eq!(
            err("{\"\":{}}"),
            ("snbt.parser.empty_key".into(), vec![], 6)
        );
        assert_eq!(
            err("foo(1)"),
            (
                "snbt.parser.no_such_operation".into(),
                vec!["foo/1".into()],
                6
            )
        );
        assert_eq!(
            err("bool(\"x\")"),
            ("snbt.parser.expected_number_or_boolean".into(), vec![], 9)
        );
        assert_eq!(
            err("-0x1"),
            ("argument.literal.incorrect".into(), vec!["u|U".into()], 4)
        );
        assert_eq!(
            err("[I;-0x1]"),
            ("snbt.parser.expected_non_negative_number".into(), vec![], 8)
        );
        assert_eq!(
            err("300b"),
            (
                "snbt.parser.number_parse_failure".into(),
                vec!["Value out of range. Value:\"300\" Radix:10".into()],
                4
            )
        );
        assert_eq!(
            err("99999999999b"),
            (
                "snbt.parser.number_parse_failure".into(),
                vec!["For input string: \"99999999999\"".into()],
                12
            )
        );
        assert_eq!(
            err("0x"),
            ("snbt.parser.expected_hex_numeral".into(), vec![], 2)
        );
        assert_eq!(
            err("\"\\q\""),
            ("argument.literal.incorrect".into(), vec!["b".into()], 2)
        );
        assert_eq!(
            err("\"\\x4\""),
            (
                "snbt.parser.expected_hex_escape".into(),
                vec!["2".into()],
                3
            )
        );
        assert_eq!(
            err("\"\\UFFFFFFFF\""),
            (
                "snbt.parser.invalid_codepoint".into(),
                vec!["U+FFFFFFFF".into()],
                11
            )
        );
        assert_eq!(
            err("1_"),
            ("argument.literal.incorrect".into(), vec!["(".into()], 2)
        );
        assert_eq!(err("1e999"), ("argument.nbt.trailing".into(), vec![], 1));
        assert_eq!(err("{a:1} x"), ("argument.nbt.trailing".into(), vec![], 6));
        assert_eq!(
            err(""),
            ("snbt.parser.expected_unquoted_string".into(), vec![], 0)
        );
        // An unterminated compound: the furthest error is the first terminal tried there.
        assert_eq!(
            err("{a:1"),
            ("argument.literal.incorrect".into(), vec![".".into()], 4)
        );
        assert_eq!(
            err("007"),
            ("argument.literal.incorrect".into(), vec![".".into()], 3)
        );
    }

    #[test]
    fn positions_are_utf16_units() {
        // The emoji is two UTF-16 units.
        assert_eq!(
            err("\"😀"),
            ("snbt.parser.invalid_string_contents".into(), vec![], 3)
        );
    }

    #[test]
    fn prefix_parsing_stops_after_the_value() {
        let units: Vec<u16> = "say {a:1} rest".encode_utf16().collect();
        let (tag, end) = parse_prefix(&units, 4).unwrap();
        assert!(matches!(tag, Tag::Compound(_)));
        assert_eq!(end, 9);
        let units: Vec<u16> = "[1]".encode_utf16().collect();
        let e = parse_compound_prefix(&units, 0).unwrap_err();
        assert_eq!((e.kind, e.cursor), (SnbtErrorKind::ExpectedCompound, 3));
    }

    #[test]
    fn nesting_is_capped() {
        let deep = "[".repeat(MAX_DEPTH + 5);
        assert_eq!(parse(&deep).unwrap_err().kind, SnbtErrorKind::TooDeep);
        let fine = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert!(parse(&fine).is_ok());
    }

    #[test]
    fn suggestions_list_expected_terminals() {
        let units: Vec<u16> = "{a:1".encode_utf16().collect();
        let (cursor, list) = suggestions(&units, 0);
        assert_eq!(cursor, 4);
        assert!(list.contains(&",".to_owned()));
        assert!(list.contains(&"}".to_owned()));
        let units: Vec<u16> = "-x".encode_utf16().collect();
        let (_, list) = suggestions(&units, 0);
        assert!(list.contains(&"true".to_owned()));
    }

    #[test]
    fn java_uuid_parsing_is_lenient() {
        assert!(java_uuid_from_string("1-1-1-1-1").is_some());
        assert!(java_uuid_from_string("dd12be42-52a9-4a91-a8a1-11c01849e498").is_some());
        assert!(java_uuid_from_string("1-1-1-1").is_none());
        assert!(java_uuid_from_string("-1-1-1-1").is_none());
        assert!(java_uuid_from_string("g-1-1-1-1").is_none());
    }
}
