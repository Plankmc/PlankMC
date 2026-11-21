// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! [`StringReader`]: a cursor over a command string, in UTF-16 code units.

use std::sync::Arc;

use crate::error::{CommandSyntaxError, built_in};
use crate::java;

/// `\`: escapes the terminator or itself inside a quoted string.
pub const SYNTAX_ESCAPE: u16 = 0x5C;
/// `"`: starts and ends a double-quoted string.
pub const SYNTAX_DOUBLE_QUOTE: u16 = 0x22;
/// `'`: starts and ends a single-quoted string.
pub const SYNTAX_SINGLE_QUOTE: u16 = 0x27;
/// The space that separates arguments (`CommandDispatcher.ARGUMENT_SEPARATOR_CHAR`).
pub const ARGUMENT_SEPARATOR: u16 = 0x20;

/// A cursor over a command string.
///
/// The string is held as UTF-16 code units, like a Java `String`: the cursor, every length and
/// every position is a UTF-16 unit index, and [`peek`](Self::peek)/[`read`](Self::read) return
/// single units. Cloning is cheap (the text is shared), which is what Brigadier's copy
/// constructor does.
///
/// Where Java would throw `StringIndexOutOfBoundsException` (peeking past the end), this
/// returns the unit `0` instead; callers check [`can_read`](Self::can_read) first, as in Java.
#[derive(Clone, Debug)]
pub struct StringReader {
    string: Arc<str>,
    units: Arc<[u16]>,
    cursor: usize,
}

impl StringReader {
    /// A reader at the start of `input`.
    pub fn new(input: &str) -> Self {
        Self {
            string: Arc::from(input),
            units: java::to_utf16(input).into(),
            cursor: 0,
        }
    }

    /// The whole string (`getString()`).
    pub fn string(&self) -> &str {
        &self.string
    }

    pub(crate) fn shared_string(&self) -> Arc<str> {
        Arc::clone(&self.string)
    }

    /// The whole string as UTF-16 units.
    pub fn units(&self) -> &[u16] {
        &self.units
    }

    /// Moves the cursor (any value is accepted, as in Java).
    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor;
    }

    /// Units left after the cursor (`getRemainingLength()`).
    pub fn remaining_length(&self) -> usize {
        self.units.len().saturating_sub(self.cursor)
    }

    /// Length of the string in UTF-16 units (`getTotalLength()`).
    pub fn total_length(&self) -> usize {
        self.units.len()
    }

    /// Cursor position in UTF-16 units (`getCursor()`).
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The text before the cursor (`getRead()`).
    pub fn get_read(&self) -> String {
        self.substring(0, self.cursor)
    }

    /// The text from the cursor on (`getRemaining()`).
    pub fn remaining(&self) -> String {
        self.substring(self.cursor, self.units.len())
    }

    /// The text of the unit range `[start, end)` (clamped to the string).
    pub fn substring(&self, start: usize, end: usize) -> String {
        java::utf16_substring(&self.units, start, end)
    }

    /// Whether `length` more units can be read (`canRead(length)`).
    pub fn can_read_length(&self, length: usize) -> bool {
        self.cursor.saturating_add(length) <= self.units.len()
    }

    /// Whether at least one more unit can be read (`canRead()`).
    pub fn can_read(&self) -> bool {
        self.can_read_length(1)
    }

    /// The unit at the cursor (`peek()`).
    pub fn peek(&self) -> u16 {
        self.peek_at(0)
    }

    /// The unit `offset` units after the cursor (`peek(offset)`).
    pub fn peek_at(&self, offset: usize) -> u16 {
        self.units
            .get(self.cursor.saturating_add(offset))
            .copied()
            .unwrap_or(0)
    }

    /// Returns the unit at the cursor and advances (`read()`).
    pub fn read(&mut self) -> u16 {
        let unit = self.peek();
        self.cursor = self.cursor.saturating_add(1);
        unit
    }

    /// Advances the cursor by one unit (`skip()`).
    pub fn skip(&mut self) {
        self.cursor = self.cursor.saturating_add(1);
    }

    /// `0-9`, `.` and `-`: the units a number may consist of.
    pub fn is_allowed_number(unit: u16) -> bool {
        matches!(unit, 0x30..=0x39 | 0x2E | 0x2D)
    }

    /// `"` or `'`.
    pub fn is_quoted_string_start(unit: u16) -> bool {
        unit == SYNTAX_DOUBLE_QUOTE || unit == SYNTAX_SINGLE_QUOTE
    }

    /// `0-9`, `A-Z`, `a-z`, `_`, `-`, `.` and `+`: the units of an unquoted string.
    pub fn is_allowed_in_unquoted_string(unit: u16) -> bool {
        matches!(unit, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A | 0x5F | 0x2D | 0x2E | 0x2B)
    }

    /// Skips units for which Java's `Character.isWhitespace` holds.
    pub fn skip_whitespace(&mut self) {
        while self.can_read() && java::is_whitespace(self.peek()) {
            self.skip();
        }
    }

    /// Consumes the longest run of number units and returns it.
    fn read_number_text(&mut self) -> (usize, String) {
        let start = self.cursor;
        while self.can_read() && Self::is_allowed_number(self.peek()) {
            self.skip();
        }
        (start, self.substring(start, self.cursor))
    }

    /// Reads an `int` (`readInt()`), accepting what `Integer.parseInt` accepts.
    pub fn read_int(&mut self) -> Result<i32, CommandSyntaxError> {
        let (start, number) = self.read_number_text();
        if number.is_empty() {
            return Err(built_in::reader_expected_int().with_context(self));
        }
        if let Ok(value) = number.parse::<i32>() {
            Ok(value)
        } else {
            self.cursor = start;
            Err(built_in::reader_invalid_int(&number).with_context(self))
        }
    }

    /// Reads a `long` (`readLong()`), accepting what `Long.parseLong` accepts.
    pub fn read_long(&mut self) -> Result<i64, CommandSyntaxError> {
        let (start, number) = self.read_number_text();
        if number.is_empty() {
            return Err(built_in::reader_expected_long().with_context(self));
        }
        if let Ok(value) = number.parse::<i64>() {
            Ok(value)
        } else {
            self.cursor = start;
            Err(built_in::reader_invalid_long(&number).with_context(self))
        }
    }

    /// Reads a `double` (`readDouble()`), accepting what `Double.parseDouble` accepts on the
    /// number units (`1`, `1.`, `.5`, `-.5`, but not `.` or `1.2.3`).
    pub fn read_double(&mut self) -> Result<f64, CommandSyntaxError> {
        let (start, number) = self.read_number_text();
        if number.is_empty() {
            return Err(built_in::reader_expected_double().with_context(self));
        }
        if let Ok(value) = number.parse::<f64>() {
            Ok(value)
        } else {
            self.cursor = start;
            Err(built_in::reader_invalid_double(&number).with_context(self))
        }
    }

    /// Reads a `float` (`readFloat()`), with the same acceptance as [`read_double`](Self::read_double).
    pub fn read_float(&mut self) -> Result<f32, CommandSyntaxError> {
        let (start, number) = self.read_number_text();
        if number.is_empty() {
            return Err(built_in::reader_expected_float().with_context(self));
        }
        if let Ok(value) = number.parse::<f32>() {
            Ok(value)
        } else {
            self.cursor = start;
            Err(built_in::reader_invalid_float(&number).with_context(self))
        }
    }

    /// Reads a possibly empty run of unquoted-string units (`readUnquotedString()`).
    pub fn read_unquoted_string(&mut self) -> String {
        let start = self.cursor;
        while self.can_read() && Self::is_allowed_in_unquoted_string(self.peek()) {
            self.skip();
        }
        self.substring(start, self.cursor)
    }

    /// Reads a quoted string (`readQuotedString()`); empty input yields `""`.
    pub fn read_quoted_string(&mut self) -> Result<String, CommandSyntaxError> {
        if !self.can_read() {
            return Ok(String::new());
        }
        let next = self.peek();
        if !Self::is_quoted_string_start(next) {
            return Err(built_in::reader_expected_start_of_quote().with_context(self));
        }
        self.skip();
        self.read_string_until(next)
    }

    /// Reads up to (and consumes) `terminator`, handling `\` escapes of the terminator and of
    /// the backslash (`readStringUntil(terminator)`).
    pub fn read_string_until(&mut self, terminator: u16) -> Result<String, CommandSyntaxError> {
        let mut result: Vec<u16> = Vec::new();
        let mut escaped = false;
        while self.can_read() {
            let unit = self.read();
            if escaped {
                if unit == terminator || unit == SYNTAX_ESCAPE {
                    result.push(unit);
                    escaped = false;
                } else {
                    self.cursor -= 1;
                    let character = String::from_utf16_lossy(&[unit]);
                    return Err(built_in::reader_invalid_escape(&character).with_context(self));
                }
            } else if unit == SYNTAX_ESCAPE {
                escaped = true;
            } else if unit == terminator {
                return Ok(String::from_utf16_lossy(&result));
            } else {
                result.push(unit);
            }
        }
        Err(built_in::reader_expected_end_of_quote().with_context(self))
    }

    /// A quoted string if the next unit is a quote, otherwise an unquoted one (`readString()`).
    pub fn read_string(&mut self) -> Result<String, CommandSyntaxError> {
        if !self.can_read() {
            return Ok(String::new());
        }
        let next = self.peek();
        if Self::is_quoted_string_start(next) {
            self.skip();
            return self.read_string_until(next);
        }
        Ok(self.read_unquoted_string())
    }

    /// Reads exactly `true` or `false` (case-sensitive) (`readBoolean()`).
    pub fn read_boolean(&mut self) -> Result<bool, CommandSyntaxError> {
        let start = self.cursor;
        let value = self.read_string()?;
        if value.is_empty() {
            return Err(built_in::reader_expected_bool().with_context(self));
        }
        match value.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => {
                self.cursor = start;
                Err(built_in::reader_invalid_bool(&value).with_context(self))
            }
        }
    }

    /// Consumes `unit` or fails with `"Expected '<unit>'"` (`expect(c)`).
    pub fn expect(&mut self, unit: u16) -> Result<(), CommandSyntaxError> {
        if !self.can_read() || self.peek() != unit {
            let symbol = String::from_utf16_lossy(&[unit]);
            return Err(built_in::reader_expected_symbol(&symbol).with_context(self));
        }
        self.skip();
        Ok(())
    }
}

impl From<&str> for StringReader {
    fn from(input: &str) -> Self {
        Self::new(input)
    }
}
