// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! [`StringRange`]: a half-open range of UTF-16 code units.

use std::fmt;

use crate::java;
use crate::reader::StringReader;

/// A half-open range `[start, end)` of UTF-16 code units in a command string.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct StringRange {
    start: usize,
    end: usize,
}

impl StringRange {
    /// A range from `start` to `end` (`new StringRange(start, end)`).
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// An empty range at `pos`.
    pub const fn at(pos: usize) -> Self {
        Self::new(pos, pos)
    }

    /// A range from `start` to `end`.
    pub const fn between(start: usize, end: usize) -> Self {
        Self::new(start, end)
    }

    /// The smallest range covering both `a` and `b`.
    pub fn encompassing(a: Self, b: Self) -> Self {
        Self::new(a.start.min(b.start), a.end.max(b.end))
    }

    /// First unit of the range.
    pub const fn start(self) -> usize {
        self.start
    }

    /// One past the last unit of the range.
    pub const fn end(self) -> usize {
        self.end
    }

    /// The text this range covers in `input` (clamped to the input).
    pub fn get(self, input: &str) -> String {
        java::substring(input, self.start, self.end)
    }

    /// The text this range covers in the reader's string.
    pub fn get_from(self, reader: &StringReader) -> String {
        java::utf16_substring(reader.units(), self.start, self.end)
    }

    /// Whether the range is empty.
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Length in UTF-16 units (Java's `end - start`; zero if the range is inverted).
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }
}

impl fmt::Display for StringRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StringRange{{start={}, end={}}}", self.start, self.end)
    }
}
