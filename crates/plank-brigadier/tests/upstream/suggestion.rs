// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `SuggestionTest`, `SuggestionsTest` and `SuggestionsBuilderTest`.

use plank_brigadier::{StringRange, Suggestion, Suggestions, SuggestionsBuilder};

// --- SuggestionTest ---

#[test]
fn apply_insertation_start() {
    let suggestion = Suggestion::new(StringRange::at(0), "And so I said: ");
    assert_eq!(
        suggestion.apply("Hello world!"),
        "And so I said: Hello world!"
    );
}

#[test]
fn apply_insertation_middle() {
    let suggestion = Suggestion::new(StringRange::at(6), "small ");
    assert_eq!(suggestion.apply("Hello world!"), "Hello small world!");
}

#[test]
fn apply_insertation_end() {
    let suggestion = Suggestion::new(StringRange::at(5), " world!");
    assert_eq!(suggestion.apply("Hello"), "Hello world!");
}

#[test]
fn apply_replacement_start() {
    let suggestion = Suggestion::new(StringRange::between(0, 5), "Goodbye");
    assert_eq!(suggestion.apply("Hello world!"), "Goodbye world!");
}

#[test]
fn apply_replacement_middle() {
    let suggestion = Suggestion::new(StringRange::between(6, 11), "Alex");
    assert_eq!(suggestion.apply("Hello world!"), "Hello Alex!");
}

#[test]
fn apply_replacement_end() {
    let suggestion = Suggestion::new(StringRange::between(6, 12), "Creeper!");
    assert_eq!(suggestion.apply("Hello world!"), "Hello Creeper!");
}

#[test]
fn apply_replacement_everything() {
    let suggestion = Suggestion::new(StringRange::between(0, 12), "Oh dear.");
    assert_eq!(suggestion.apply("Hello world!"), "Oh dear.");
}

#[test]
fn expand_unchanged() {
    let suggestion = Suggestion::new(StringRange::at(1), "oo");
    assert_eq!(suggestion.expand("f", StringRange::at(1)), suggestion);
}

#[test]
fn expand_left() {
    let suggestion = Suggestion::new(StringRange::at(1), "oo");
    assert_eq!(
        suggestion.expand("f", StringRange::between(0, 1)),
        Suggestion::new(StringRange::between(0, 1), "foo")
    );
}

#[test]
fn expand_right() {
    let suggestion = Suggestion::new(StringRange::at(0), "minecraft:");
    assert_eq!(
        suggestion.expand("fish", StringRange::between(0, 4)),
        Suggestion::new(StringRange::between(0, 4), "minecraft:fish")
    );
}

#[test]
fn expand_both() {
    let suggestion = Suggestion::new(StringRange::at(11), "minecraft:");
    assert_eq!(
        suggestion.expand("give Steve fish_block", StringRange::between(5, 21)),
        Suggestion::new(StringRange::between(5, 21), "Steve minecraft:fish_block")
    );
}

#[test]
fn expand_replacement() {
    let suggestion = Suggestion::new(StringRange::between(6, 11), "strangers");
    assert_eq!(
        suggestion.expand("Hello world!", StringRange::between(0, 12)),
        Suggestion::new(StringRange::between(0, 12), "Hello strangers!")
    );
}

// --- SuggestionsTest ---

#[test]
fn merge_empty() {
    let merged = Suggestions::merge("foo b", Vec::new());
    assert!(merged.is_empty());
}

#[test]
fn merge_single() {
    let suggestions = Suggestions::new(
        StringRange::at(5),
        vec![Suggestion::new(StringRange::at(5), "ar")],
    );
    let merged = Suggestions::merge("foo b", vec![suggestions.clone()]);
    assert_eq!(merged, suggestions);
}

#[test]
fn merge_multiple() {
    let at5 = StringRange::at(5);
    let r45 = StringRange::between(4, 5);
    let a = Suggestions::new(
        at5,
        vec![
            Suggestion::new(at5, "ar"),
            Suggestion::new(at5, "az"),
            Suggestion::new(at5, "Az"),
        ],
    );
    let b = Suggestions::new(
        r45,
        vec![
            Suggestion::new(r45, "foo"),
            Suggestion::new(r45, "qux"),
            Suggestion::new(r45, "apple"),
            Suggestion::new(r45, "Bar"),
        ],
    );
    let merged = Suggestions::merge("foo b", vec![a, b]);
    let expected: Vec<Suggestion> = ["apple", "bar", "Bar", "baz", "bAz", "foo", "qux"]
        .into_iter()
        .map(|text| Suggestion::new(r45, text))
        .collect();
    assert_eq!(merged.list(), expected);
}

// --- SuggestionsBuilderTest ---

fn builder() -> SuggestionsBuilder {
    SuggestionsBuilder::new("Hello w", 6)
}

#[test]
fn suggest_appends() {
    let result = builder().suggest("world!").build();
    assert_eq!(
        result.list(),
        [Suggestion::new(StringRange::between(6, 7), "world!")]
    );
    assert_eq!(result.range(), StringRange::between(6, 7));
    assert!(!result.is_empty());
}

#[test]
fn suggest_replaces() {
    let result = builder().suggest("everybody").build();
    assert_eq!(
        result.list(),
        [Suggestion::new(StringRange::between(6, 7), "everybody")]
    );
    assert_eq!(result.range(), StringRange::between(6, 7));
    assert!(!result.is_empty());
}

#[test]
fn suggest_noop() {
    let result = builder().suggest("w").build();
    assert!(result.list().is_empty());
    assert!(result.is_empty());
}

#[test]
fn suggest_multiple() {
    let result = builder()
        .suggest("world!")
        .suggest("everybody")
        .suggest("weekend")
        .build();
    let range = StringRange::between(6, 7);
    assert_eq!(
        result.list(),
        [
            Suggestion::new(range, "everybody"),
            Suggestion::new(range, "weekend"),
            Suggestion::new(range, "world!")
        ]
    );
    assert_eq!(result.range(), range);
    assert!(!result.is_empty());
}

#[test]
fn restart() {
    let mut builder = builder();
    builder.suggest("won't be included in restart");
    let other = builder.restart();
    assert_eq!(other.input(), builder.input());
    assert_eq!(other.start(), builder.start());
    assert_eq!(other.remaining(), builder.remaining());
    assert!(other.build().is_empty());
}

fn texts(result: &Suggestions) -> Vec<&str> {
    result.list().iter().map(Suggestion::text).collect()
}

#[test]
fn sort_alphabetical() {
    let result = builder()
        .suggest("2")
        .suggest("4")
        .suggest("6")
        .suggest("8")
        .suggest("30")
        .suggest("32")
        .build();
    assert_eq!(texts(&result), ["2", "30", "32", "4", "6", "8"]);
}

#[test]
fn sort_numerical() {
    let result = builder()
        .suggest_int(2)
        .suggest_int(4)
        .suggest_int(6)
        .suggest_int(8)
        .suggest_int(30)
        .suggest_int(32)
        .build();
    assert_eq!(texts(&result), ["2", "4", "6", "8", "30", "32"]);
}

#[test]
fn sort_mixed() {
    let result = builder()
        .suggest("11")
        .suggest("22")
        .suggest("33")
        .suggest("a")
        .suggest("b")
        .suggest("c")
        .suggest_int(2)
        .suggest_int(4)
        .suggest_int(6)
        .suggest_int(8)
        .suggest_int(30)
        .suggest_int(32)
        .suggest("3a")
        .suggest("a3")
        .build();
    assert_eq!(
        texts(&result),
        [
            "11", "2", "22", "33", "3a", "4", "6", "8", "30", "32", "a", "a3", "b", "c"
        ]
    );
}

// --- Beyond upstream: UTF-16 ranges. ---

#[test]
fn ranges_are_utf16_units() {
    // "é" is one unit and the emoji two, so "x" (the 7th character) is at unit 8.
    let input = "say \u{E9}\u{1F600} x";
    let mut builder = SuggestionsBuilder::new(input, 8);
    assert_eq!(builder.remaining(), "x");
    let result = builder.suggest("y").build();
    assert_eq!(result.range(), StringRange::between(8, 9));
    let suggestion = &result.list()[0];
    assert_eq!(suggestion.apply(input), "say \u{E9}\u{1F600} y");
    assert_eq!(
        suggestion.expand(input, StringRange::between(4, 9)).text(),
        "\u{E9}\u{1F600} y"
    );
}
