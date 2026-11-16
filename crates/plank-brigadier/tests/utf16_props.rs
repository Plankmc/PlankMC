//! Property tests: every position the crate reports is a UTF-16 code unit index, also with
//! supplementary characters (surrogate pairs) in the input.

use plank_brigadier::arguments::{escape_if_required, greedy_string, integer, word};
use plank_brigadier::{
    BuiltInErrorType, CommandDispatcher, ErrorType, Source, StringRange, StringReader, Suggestion,
    argument, java, literal,
};
use proptest::prelude::*;

#[derive(Clone, Debug, PartialEq)]
struct Src;

impl Source for Src {
    fn permission_level(&self) -> u8 {
        0
    }
}

/// Characters biased towards surrogate pairs, with some ASCII and BMP text.
fn any_char() -> impl Strategy<Value = char> {
    prop_oneof![
        3 => prop::char::range('\u{10000}', '\u{10FFFF}'),
        2 => prop::char::range('a', 'z'),
        1 => Just(' '),
        1 => Just('"'),
        1 => Just('\\'),
        1 => any::<char>(),
    ]
}

fn text(max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(any_char(), 0..max).prop_map(|chars| chars.into_iter().collect())
}

/// UTF-16 offsets of every character boundary (including the end).
fn boundaries(input: &str) -> Vec<usize> {
    let mut offsets = vec![0];
    let mut offset = 0;
    for c in input.chars() {
        offset += c.len_utf16();
        offsets.push(offset);
    }
    offsets
}

proptest! {
    #[test]
    fn reader_lengths_are_utf16(input in text(24)) {
        let mut reader = StringReader::new(&input);
        prop_assert_eq!(reader.total_length(), input.encode_utf16().count());
        for &cursor in &boundaries(&input) {
            reader.set_cursor(cursor);
            let read = reader.get_read();
            let remaining = reader.remaining();
            prop_assert_eq!(java::utf16_len(&read), cursor);
            prop_assert_eq!(format!("{read}{remaining}"), input.clone());
        }
    }

    #[test]
    fn quoted_strings_round_trip(value in text(24), tail in text(6)) {
        let escaped = escape_if_required(&value);
        let input = format!("{escaped} {tail}");
        let mut reader = StringReader::new(&input);
        prop_assert_eq!(reader.read_string().unwrap(), value);
        prop_assert_eq!(reader.cursor(), java::utf16_len(&escaped));
    }

    #[test]
    fn greedy_argument_range_in_units(message in text(24)) {
        let mut dispatcher = CommandDispatcher::<Src>::new();
        dispatcher.register(literal("say").then(argument("msg", greedy_string()).executes(|_| Ok(1))));
        let input = format!("say {message}");
        let parse = dispatcher.parse(&input, Src);
        if message.is_empty() {
            // "say " leaves the separator unread.
            prop_assert!(parse.reader().can_read());
        } else {
            let argument = parse.context().argument("msg").unwrap();
            prop_assert_eq!(
                argument.range(),
                StringRange::between(4, 4 + java::utf16_len(&message))
            );
            prop_assert_eq!(argument.range().get(&input), message.clone());
            prop_assert_eq!(parse.context().range().end(), java::utf16_len(&input));
        }
    }

    #[test]
    fn error_cursor_and_context_in_units(
        prefix in prop::collection::vec(prop::char::range('\u{10000}', '\u{10FFFF}'), 0..8),
        digits in "[0-9]{1,5}",
    ) {
        // A word of supplementary characters, then an integer glued to a trailing emoji.
        let word_text: String = prefix.iter().collect();
        let mut dispatcher = CommandDispatcher::<Src>::new();
        dispatcher.register(
            literal("cmd").then(
                argument("w", word()).then(argument("n", integer()).executes(|_| Ok(1))),
            ),
        );
        let input = format!("cmd x {digits}\u{1F600}");
        let error = dispatcher.execute_input(&input, Src).unwrap_err();
        prop_assert_eq!(
            error.error_type(),
            ErrorType::BuiltIn(BuiltInErrorType::DispatcherExpectedArgumentSeparator)
        );
        let cursor = 6 + digits.len();
        prop_assert_eq!(error.cursor(), Some(cursor));

        // The context window is the 10 units before the cursor.
        let input = format!("{word_text}{digits}");
        let units = java::to_utf16(&input);
        let error = plank_brigadier::built_in::reader_expected_int()
            .with_input(input.as_str(), units.len());
        let window_start = units.len().saturating_sub(10);
        let expected = format!(
            "{}{}<--[HERE]",
            if units.len() > 10 { "..." } else { "" },
            String::from_utf16_lossy(&units[window_start..])
        );
        prop_assert_eq!(error.context(), Some(expected));
    }

    #[test]
    fn suggestion_apply_splices_units(
        input in text(16),
        replacement in text(6),
        a in 0usize..17,
        b in 0usize..17,
    ) {
        let offsets = boundaries(&input);
        let (a, b) = (a % offsets.len(), b % offsets.len());
        let (start, end) = (offsets[a.min(b)], offsets[a.max(b)]);
        let suggestion = Suggestion::new(StringRange::between(start, end), replacement.clone());
        let chars: Vec<char> = input.chars().collect();
        let expected: String = chars[..a.min(b)]
            .iter()
            .chain(replacement.chars().collect::<Vec<_>>().iter())
            .chain(chars[a.max(b)..].iter())
            .collect();
        prop_assert_eq!(suggestion.apply(&input), expected.clone());
        // Expanding to the whole input yields the applied text.
        let whole = StringRange::between(0, java::utf16_len(&input));
        let expanded = suggestion.expand(&input, whole);
        prop_assert_eq!(expanded.text(), expected);
    }

    #[test]
    fn literal_suggestion_ranges_in_units(name in text(6), typed in 0usize..7) {
        let name: String = name.chars().filter(|c| *c != ' ').collect();
        prop_assume!(!name.is_empty());
        let mut dispatcher = CommandDispatcher::<Src>::new();
        dispatcher.register(literal(name.clone()));
        let chars: Vec<char> = name.chars().collect();
        let typed = typed.min(chars.len());
        let partial: String = chars[..typed].iter().collect();
        let suggestions = dispatcher.completion_suggestions(&dispatcher.parse(&partial, Src));
        if partial == name {
            // A complete literal parses; nothing is left to suggest at the end.
            prop_assert!(suggestions.is_empty() || suggestions.range().end() == java::utf16_len(&name));
        } else if java::to_lower_case_root(&name).starts_with(&java::to_lower_case_root(&partial)) {
            prop_assert_eq!(suggestions.range(), StringRange::between(0, java::utf16_len(&partial)));
            prop_assert_eq!(suggestions.list()[0].text(), name.as_str());
        }
    }
}
