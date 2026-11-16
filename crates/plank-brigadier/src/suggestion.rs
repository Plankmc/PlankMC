// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Completion suggestions: [`Suggestion`], [`Suggestions`] and [`SuggestionsBuilder`].
//!
//! Brigadier returns suggestions through `CompletableFuture`s; this port computes them
//! synchronously (an application that needs asynchronous data resolves it before asking).
//!
//! [`Suggestions::create`] and [`Suggestions::merge`] de-duplicate through a Java `HashSet` and
//! then sort with `compareToIgnoreCase`. The order of suggestions that compare equal (case
//! variants such as `bar`/`Bar`) therefore depends on the hash set's iteration order; this port
//! reproduces that order (Java `hashCode`s, `HashMap` bucket layout and resizing) and Java's
//! sort for lists of fewer than 32 entries, so even ties and mixed integer/text suggestions come
//! out in the same order as on the vanilla server.

use std::cmp::Ordering;
use std::fmt;

use crate::java;
use crate::message::Message;
use crate::range::StringRange;

/// One completion: replace `range` of the input with `text` (`Suggestion` /
/// `IntegerSuggestion`).
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    range: StringRange,
    text: String,
    tooltip: Option<Message>,
    /// `Some` for an `IntegerSuggestion`.
    integer: Option<i32>,
}

impl Suggestion {
    /// A text suggestion without tooltip.
    pub fn new(range: StringRange, text: impl Into<String>) -> Self {
        Self {
            range,
            text: text.into(),
            tooltip: None,
            integer: None,
        }
    }

    /// A text suggestion with an optional tooltip.
    pub fn with_tooltip(
        range: StringRange,
        text: impl Into<String>,
        tooltip: Option<Message>,
    ) -> Self {
        Self {
            range,
            text: text.into(),
            tooltip,
            integer: None,
        }
    }

    /// An integer suggestion (`IntegerSuggestion`): its text is the decimal value, and it sorts
    /// numerically against other integer suggestions.
    pub fn integer(range: StringRange, value: i32, tooltip: Option<Message>) -> Self {
        Self {
            range,
            text: value.to_string(),
            tooltip,
            integer: Some(value),
        }
    }

    /// The replaced range, in UTF-16 units.
    pub fn range(&self) -> StringRange {
        self.range
    }

    /// The replacement text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The tooltip, if any.
    pub fn tooltip(&self) -> Option<&Message> {
        self.tooltip.as_ref()
    }

    /// The value of an integer suggestion.
    pub fn integer_value(&self) -> Option<i32> {
        self.integer
    }

    /// `input` with this suggestion applied.
    pub fn apply(&self, input: &str) -> String {
        let units = java::to_utf16(input);
        if self.range.start() == 0 && self.range.end() == units.len() {
            return self.text.clone();
        }
        let mut result = String::new();
        if self.range.start() > 0 {
            result.push_str(&java::utf16_substring(&units, 0, self.range.start()));
        }
        result.push_str(&self.text);
        if self.range.end() < units.len() {
            result.push_str(&java::utf16_substring(
                &units,
                self.range.end(),
                units.len(),
            ));
        }
        result
    }

    /// This suggestion widened to `range` by copying the uncovered parts of `command`
    /// (`expand`). An integer suggestion becomes a plain text one unless the range is unchanged,
    /// as in Brigadier.
    #[must_use]
    pub fn expand(&self, command: &str, range: StringRange) -> Self {
        if range == self.range {
            return self.clone();
        }
        let units = java::to_utf16(command);
        let mut result = String::new();
        if range.start() < self.range.start() {
            result.push_str(&java::utf16_substring(
                &units,
                range.start(),
                self.range.start(),
            ));
        }
        result.push_str(&self.text);
        if range.end() > self.range.end() {
            result.push_str(&java::utf16_substring(
                &units,
                self.range.end(),
                range.end(),
            ));
        }
        Self::with_tooltip(range, result, self.tooltip.clone())
    }

    /// Brigadier's natural order (`compareTo`): integer suggestions numerically against each
    /// other, otherwise the text with `String.compareTo`.
    pub fn compare_to(&self, other: &Self) -> Ordering {
        if let (Some(a), Some(b)) = (self.integer, other.integer) {
            return a.cmp(&b);
        }
        java::compare_to(&self.text, &other.text)
    }

    /// The order used to sort suggestions (`compareToIgnoreCase`): an integer suggestion uses
    /// [`compare_to`](Self::compare_to); a text suggestion compares texts case-insensitively.
    pub fn compare_to_ignore_case(&self, other: &Self) -> Ordering {
        if self.integer.is_some() {
            return self.compare_to(other);
        }
        java::compare_to_ignore_case(&self.text, &other.text)
    }

    /// Java's `hashCode` (`Objects.hash(range, text, tooltip)`, plus the value for integer
    /// suggestions). Tooltips hash by their plain text (Java uses the message's own hash).
    fn java_hash(&self) -> i32 {
        let range_hash = 31i32
            .wrapping_add(java_int(self.range.start()))
            .wrapping_mul(31)
            .wrapping_add(java_int(self.range.end()));
        let tooltip_hash = self.tooltip.as_ref().map_or(0, Message::java_hash);
        let base = 31i32
            .wrapping_add(range_hash)
            .wrapping_mul(31)
            .wrapping_add(java::string_hash(&self.text))
            .wrapping_mul(31)
            .wrapping_add(tooltip_hash);
        match self.integer {
            Some(value) => 31i32
                .wrapping_add(base)
                .wrapping_mul(31)
                .wrapping_add(value),
            None => base,
        }
    }
}

/// A position as a Java `int` (positions never exceed `i32::MAX` in practice).
fn java_int(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

impl fmt::Display for Suggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tooltip = self
            .tooltip
            .as_ref()
            .map_or("null".to_owned(), Message::string);
        match self.integer {
            Some(value) => write!(
                f,
                "IntegerSuggestion{{value={value}, range={}, text='{}', tooltip='{tooltip}'}}",
                self.range, self.text
            ),
            None => write!(
                f,
                "Suggestion{{range={}, text='{}', tooltip='{tooltip}'}}",
                self.range, self.text
            ),
        }
    }
}

/// A set of suggestions sharing one range (`Suggestions`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Suggestions {
    range: StringRange,
    list: Vec<Suggestion>,
}

impl Suggestions {
    /// Suggestions with an explicit range and list (kept as given).
    pub fn new(range: StringRange, list: Vec<Suggestion>) -> Self {
        Self { range, list }
    }

    /// No suggestions, range `[0, 0)` (`Suggestions.empty()`).
    pub fn empty() -> Self {
        Self::default()
    }

    /// The common range of all suggestions.
    pub fn range(&self) -> StringRange {
        self.range
    }

    /// The suggestions, sorted.
    pub fn list(&self) -> &[Suggestion] {
        &self.list
    }

    /// Consumes the set, returning the suggestions.
    pub fn into_list(self) -> Vec<Suggestion> {
        self.list
    }

    /// Whether there are no suggestions.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Merges several sets (`Suggestions.merge`): none gives the empty set, one is returned
    /// unchanged, more are re-created from the union of their suggestions.
    pub fn merge(command: &str, input: Vec<Suggestions>) -> Self {
        if input.len() <= 1 {
            return input.into_iter().next().unwrap_or_default();
        }
        let union = java_hash_set(input.into_iter().flat_map(Suggestions::into_list));
        Self::create(command, &union)
    }

    /// Builds a set from loose suggestions (`Suggestions.create`): the range becomes the union
    /// of all ranges, every suggestion is expanded to it, duplicates are removed and the rest
    /// is sorted with [`Suggestion::compare_to_ignore_case`].
    pub fn create(command: &str, suggestions: &[Suggestion]) -> Self {
        if suggestions.is_empty() {
            return Self::empty();
        }
        let mut start = usize::MAX;
        let mut end = usize::MIN;
        for suggestion in suggestions {
            start = start.min(suggestion.range().start());
            end = end.max(suggestion.range().end());
        }
        let range = StringRange::new(start, end);
        let mut sorted = java_hash_set(suggestions.iter().map(|s| s.expand(command, range)));
        java_sort(&mut sorted, Suggestion::compare_to_ignore_case);
        Self::new(range, sorted)
    }
}

impl fmt::Display for Suggestions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Suggestions{{range={}, suggestions=[", self.range)?;
        for (i, suggestion) in self.list.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{suggestion}")?;
        }
        f.write_str("]}")
    }
}

/// Inserts `items` into an emulated `java.util.HashSet` (default capacity 16, load factor
/// 0.75) and returns its iteration order. Equal elements keep their first occurrence.
fn java_hash_set(items: impl IntoIterator<Item = Suggestion>) -> Vec<Suggestion> {
    const TREEIFY_BIN_LENGTH: usize = 9;
    const MIN_TREEIFY_CAPACITY: usize = 64;

    fn bucket(hash: u32, capacity: usize) -> usize {
        usize::try_from(hash).unwrap_or(0) & (capacity - 1)
    }

    fn resize(buckets: &mut Vec<Vec<(u32, Suggestion)>>) {
        let capacity = buckets.len() * 2;
        let old = std::mem::replace(buckets, vec![Vec::new(); capacity]);
        for entry in old.into_iter().flatten() {
            let index = bucket(entry.0, capacity);
            buckets[index].push(entry);
        }
    }

    let mut buckets: Vec<Vec<(u32, Suggestion)>> = vec![Vec::new(); 16];
    let mut threshold = 12usize;
    let mut size = 0usize;
    for item in items {
        // `HashMap.hash`: h ^ (h >>> 16), on the bits of the Java int.
        let raw = u32::from_ne_bytes(item.java_hash().to_ne_bytes());
        let hash = raw ^ (raw >> 16);
        let index = bucket(hash, buckets.len());
        if buckets[index].iter().any(|(h, e)| *h == hash && *e == item) {
            continue;
        }
        buckets[index].push((hash, item));
        if buckets[index].len() >= TREEIFY_BIN_LENGTH && buckets.len() < MIN_TREEIFY_CAPACITY {
            // `treeifyBin` resizes small tables instead of building a tree.
            resize(&mut buckets);
            threshold *= 2;
        }
        size += 1;
        if size > threshold {
            resize(&mut buckets);
            threshold *= 2;
        }
    }
    buckets
        .into_iter()
        .flatten()
        .map(|(_, suggestion)| suggestion)
        .collect()
}

/// Java's `List.sort` for short lists: `TimSort`'s initial run detection followed by its
/// stable binary insertion sort. Longer lists are sorted with the same insertion sort, which
/// is also stable and so gives Java's result whenever the comparator is consistent (it is not
/// only when integer and text suggestions are mixed, which vanilla never does).
fn java_sort(list: &mut Vec<Suggestion>, compare: impl Fn(&Suggestion, &Suggestion) -> Ordering) {
    let len = list.len();
    if len < 2 {
        return;
    }
    let mut run_end = 2;
    if compare(&list[1], &list[0]) == Ordering::Less {
        while run_end < len && compare(&list[run_end], &list[run_end - 1]) == Ordering::Less {
            run_end += 1;
        }
        list[..run_end].reverse();
    } else {
        while run_end < len && compare(&list[run_end], &list[run_end - 1]) != Ordering::Less {
            run_end += 1;
        }
    }
    for start in run_end..len {
        let mut left = 0;
        let mut right = start;
        while left < right {
            let mid = usize::midpoint(left, right);
            if compare(&list[start], &list[mid]) == Ordering::Less {
                right = mid;
            } else {
                left = mid + 1;
            }
        }
        let pivot = list.remove(start);
        list.insert(left, pivot);
    }
}

/// Collects suggestions for one position of the input (`SuggestionsBuilder`).
#[derive(Clone, Debug)]
pub struct SuggestionsBuilder {
    input: String,
    input_lower_case: String,
    input_length: usize,
    start: usize,
    remaining: String,
    remaining_lower_case: String,
    result: Vec<Suggestion>,
}

impl SuggestionsBuilder {
    /// A builder for suggestions replacing `input` from `start` (UTF-16 units) to its end.
    pub fn new(input: &str, start: usize) -> Self {
        Self::with_lower_case(input, &java::to_lower_case_root(input), start)
    }

    /// Like [`new`](Self::new) with a precomputed `toLowerCase(Locale.ROOT)` of `input`.
    pub fn with_lower_case(input: &str, input_lower_case: &str, start: usize) -> Self {
        let units = java::to_utf16(input);
        let lower_units = java::to_utf16(input_lower_case);
        Self {
            input: input.to_owned(),
            input_lower_case: input_lower_case.to_owned(),
            input_length: units.len(),
            start,
            remaining: java::utf16_substring(&units, start, units.len()),
            remaining_lower_case: java::utf16_substring(&lower_units, start, lower_units.len()),
            result: Vec::new(),
        }
    }

    /// The (truncated) input.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// Where the suggested replacements start, in UTF-16 units.
    pub fn start(&self) -> usize {
        self.start
    }

    /// The input from [`start`](Self::start) on.
    pub fn remaining(&self) -> &str {
        &self.remaining
    }

    /// The lower-cased input from [`start`](Self::start) on.
    pub fn remaining_lower_case(&self) -> &str {
        &self.remaining_lower_case
    }

    /// The suggestions added so far, combined (`build()`).
    pub fn build(&self) -> Suggestions {
        Suggestions::create(&self.input, &self.result)
    }

    fn range(&self) -> StringRange {
        StringRange::between(self.start, self.input_length)
    }

    /// Suggests `text`, unless it equals the remaining input.
    pub fn suggest(&mut self, text: impl Into<String>) -> &mut Self {
        self.suggest_with_tooltip(text, None)
    }

    /// Suggests `text` with a tooltip, unless it equals the remaining input.
    pub fn suggest_with_tooltip(
        &mut self,
        text: impl Into<String>,
        tooltip: Option<Message>,
    ) -> &mut Self {
        let text = text.into();
        if text == self.remaining {
            return self;
        }
        let range = self.range();
        self.result
            .push(Suggestion::with_tooltip(range, text, tooltip));
        self
    }

    /// Suggests an integer (always added, even if it equals the remaining input).
    pub fn suggest_int(&mut self, value: i32) -> &mut Self {
        self.suggest_int_with_tooltip(value, None)
    }

    /// Suggests an integer with a tooltip.
    pub fn suggest_int_with_tooltip(&mut self, value: i32, tooltip: Option<Message>) -> &mut Self {
        let range = self.range();
        self.result.push(Suggestion::integer(range, value, tooltip));
        self
    }

    /// Adds every suggestion collected by `other`.
    pub fn add(&mut self, other: &SuggestionsBuilder) -> &mut Self {
        self.result.extend(other.result.iter().cloned());
        self
    }

    /// A fresh builder over the same input starting at `start` (`createOffset`).
    #[must_use]
    pub fn create_offset(&self, start: usize) -> Self {
        Self::with_lower_case(&self.input, &self.input_lower_case, start)
    }

    /// A fresh builder over the same input and start (`restart`).
    #[must_use]
    pub fn restart(&self) -> Self {
        self.create_offset(self.start)
    }
}
