//! Text from outside on its way into the log.
//!
//! Names, reasons, proxy data and values from files are chosen by other people. In a log
//! line they must not start a line of their own, drive the terminal that shows them or fill
//! the file.

use std::borrow::Cow;

/// The characters of one value from outside that a log line carries.
const VALUE_CHARS: usize = 256;

/// The characters of a whole rendered message, which may hold several such values.
const LINE_CHARS: usize = 32 * 1024;

/// What follows a value that was cut.
const CUT: &str = "...";

/// One value from outside (a name, a reason, a value from a file) as a log line may carry
/// it: control characters, line breaks and direction overrides become spaces, and after 256
/// characters the rest reads `...`.
pub fn log_text(text: &str) -> Cow<'_, str> {
    bounded(text, VALUE_CHARS)
}

/// A whole message rendered to English that holds texts from outside, cleaned like
/// [`log_text`], with room for 32768 characters.
pub fn log_line(text: &str) -> Cow<'_, str> {
    bounded(text, LINE_CHARS)
}

fn bounded(text: &str, limit: usize) -> Cow<'_, str> {
    let cut = text.char_indices().nth(limit).map(|(at, _)| at);
    let kept = &text[..cut.unwrap_or(text.len())];
    if cut.is_none() && !kept.contains(unsafe_in_log) {
        return Cow::Borrowed(text);
    }
    let mut out: String = kept
        .chars()
        .map(|c| if unsafe_in_log(c) { ' ' } else { c })
        .collect();
    if cut.is_some() {
        out.push_str(CUT);
    }
    Cow::Owned(out)
}

/// Control characters (line breaks, tab and the escape of terminal codes among them), the
/// Unicode line and paragraph separators and the overrides that reorder the text around them.
fn unsafe_in_log(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_text_is_passed_on_as_it_is() {
        assert!(matches!(log_text("Alex §a é"), Cow::Borrowed("Alex §a é")));
    }

    #[test]
    fn a_line_break_does_not_start_a_new_line() {
        assert_eq!(log_text("a\r\nb\u{2028}c\u{85}d"), "a  b c d");
    }

    #[test]
    fn a_terminal_escape_loses_its_escape_character() {
        assert_eq!(log_text("\u{1b}[31mred\u{7f}"), " [31mred ");
    }

    #[test]
    fn a_tab_and_a_direction_override_become_spaces() {
        assert_eq!(log_text("a\tb\u{202e}c"), "a b c");
        assert_eq!(log_text("a\u{200e}b\u{200f}c\u{61c}d"), "a b c d");
    }

    #[test]
    fn a_long_value_is_cut_between_characters() {
        let long = "é".repeat(VALUE_CHARS + 1);
        assert_eq!(log_text(&long), format!("{}...", "é".repeat(VALUE_CHARS)));
        let exact = "é".repeat(VALUE_CHARS);
        assert_eq!(log_text(&exact), exact);
    }

    #[test]
    fn a_whole_line_has_more_room_than_one_value() {
        let long = "x".repeat(VALUE_CHARS + 1);
        assert_eq!(log_line(&long), long);
        assert_eq!(log_line(&"x".repeat(LINE_CHARS + 9)).len(), LINE_CHARS + 3);
    }
}
