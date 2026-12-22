//! Suggestion helpers (vanilla's `SharedSuggestionProvider` statics).

use plank_brigadier::java::to_lower_case_root;
use plank_brigadier::{StringReader, SuggestionsBuilder};

/// Whether `pattern` matches `input` at its start or right after one of `.`, `_`, `/`
/// (`SharedSuggestionProvider.matchesSubStr`).
pub fn matches_sub_str(fragment: &str, text: &str) -> bool {
    // Check the fragment against the rest of the text at each segment start
    // (the beginning, and just after each separator) before moving on.
    let mut rest = text;
    loop {
        if rest.starts_with(fragment) {
            return true;
        }
        match rest.find(['.', '_', '/']) {
            Some(separator) => rest = &rest[separator + 1..],
            None => return false,
        }
    }
}

/// Suggests every value that [`matches_sub_str`] the lower-cased remaining input
/// (`SharedSuggestionProvider.suggest`).
pub fn suggest_strings<I, S>(values: I, builder: &mut SuggestionsBuilder)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let prefix = builder.remaining_lower_case().to_owned();
    for value in values {
        let value = value.as_ref();
        if matches_sub_str(&prefix, &to_lower_case_root(value)) {
            builder.suggest(value);
        }
    }
}

/// Suggests identifiers (full `namespace:path` strings) matching the remaining input by full
/// text when it contains `:`, else by namespace or path (`suggestResource`).
pub fn suggest_resources<'a>(
    values: impl IntoIterator<Item = &'a str>,
    builder: &mut SuggestionsBuilder,
) {
    let contents = builder.remaining_lower_case().to_owned();
    for value in values {
        if resource_matches(&contents, value) {
            builder.suggest(value);
        }
    }
}

/// [`suggest_resources`] for values written after `prefix` (such as `!` or `#`): with
/// typed input, only when it shares a prefix with `prefix` (`suggestResource(values, builder,
/// prefix)`).
pub fn suggest_resources_prefixed<'a>(
    values: impl IntoIterator<Item = &'a str>,
    builder: &mut SuggestionsBuilder,
    prefix: &str,
) {
    let contents = builder.remaining_lower_case().to_owned();
    if contents.is_empty() {
        for value in values {
            builder.suggest(format!("{prefix}{value}"));
        }
        return;
    }
    let common = contents
        .chars()
        .zip(prefix.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    if common == 0 {
        return;
    }
    let stripped = &contents[common..];
    for value in values {
        if resource_matches(stripped, value) {
            builder.suggest(format!("{prefix}{value}"));
        }
    }
}

fn resource_matches(contents: &str, id: &str) -> bool {
    if contents.contains(':') {
        return matches_sub_str(contents, id);
    }
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    matches_sub_str(contents, namespace) || matches_sub_str(contents, path)
}

/// Java's `String.split(" ")`: trailing empty strings removed.
fn java_split_spaces(text: &str) -> Vec<&str> {
    let mut fields: Vec<&str> = text.split(' ').collect();
    while fields.last().is_some_and(|field| field.is_empty()) {
        fields.pop();
    }
    fields
}

/// Whether `parse` accepts `text` (`Commands.createValidator`).
fn valid<T, E>(parse: fn(&mut StringReader) -> Result<T, E>, text: &str) -> bool {
    parse(&mut StringReader::new(text)).is_ok()
}

/// Three-part coordinate suggestions (`suggestCoordinates`) for the default coordinates
/// `default` (`~ ~ ~`, or `^ ^ ^` when the input starts with `^`).
pub(crate) fn suggest_coordinates<T, E>(
    builder: &mut SuggestionsBuilder,
    default: &str,
    parse: fn(&mut StringReader) -> Result<T, E>,
) {
    let current = builder.remaining().to_owned();
    let mut result = Vec::new();
    if current.is_empty() {
        let full = format!("{default} {default} {default}");
        if valid(parse, &full) {
            result.push(default.to_owned());
            result.push(format!("{default} {default}"));
            result.push(full);
        }
    } else {
        let fields = java_split_spaces(&current);
        match fields.as_slice() {
            [x] => {
                let full = format!("{x} {default} {default}");
                if valid(parse, &full) {
                    result.push(format!("{x} {default}"));
                    result.push(full);
                }
            }
            [x, y] => {
                let full = format!("{x} {y} {default}");
                if valid(parse, &full) {
                    result.push(full);
                }
            }
            _ => {}
        }
    }
    suggest_strings(result, builder);
}

/// Two-part coordinate suggestions (`suggest2DCoordinates`).
pub(crate) fn suggest_2d_coordinates<T, E>(
    builder: &mut SuggestionsBuilder,
    default: &str,
    parse: fn(&mut StringReader) -> Result<T, E>,
) {
    let current = builder.remaining().to_owned();
    let mut result = Vec::new();
    if current.is_empty() {
        let full = format!("{default} {default}");
        if valid(parse, &full) {
            result.push(default.to_owned());
            result.push(full);
        }
    } else if let [x] = java_split_spaces(&current).as_slice() {
        let full = format!("{x} {default}");
        if valid(parse, &full) {
            result.push(full);
        }
    }
    suggest_strings(result, builder);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_string_matching() {
        assert!(matches_sub_str("", "anything"));
        assert!(matches_sub_str("st", "stone"));
        assert!(!matches_sub_str("mo", "minecraft:stone"));
        assert!(matches_sub_str("st", "mossy_stone"));
        assert!(matches_sub_str("b", "a.b"));
        assert!(!matches_sub_str("c", "abc"));
        // Segment starts are visited in order: after every separator kind, and
        // the pattern may itself span a separator when checked at a start.
        assert!(matches_sub_str("c", "a/b_c"));
        assert!(matches_sub_str("a", ".a"));
        assert!(matches_sub_str("b.c", "a.b.c"));
        assert!(!matches_sub_str("a.", "ba."));
        assert!(matches_sub_str("", ""));
        assert!(!matches_sub_str("x", ""));
    }

    #[test]
    fn resources_match_namespace_or_path() {
        let mut builder = SuggestionsBuilder::new("over", 0);
        suggest_resources(
            ["minecraft:overworld", "minecraft:the_nether"],
            &mut builder,
        );
        let texts: Vec<String> = builder
            .build()
            .list()
            .iter()
            .map(|s| s.text().to_owned())
            .collect();
        assert_eq!(texts, ["minecraft:overworld"]);
        let mut builder = SuggestionsBuilder::new("!pl", 0);
        suggest_resources_prefixed(["minecraft:player", "minecraft:pig"], &mut builder, "!");
        let texts: Vec<String> = builder
            .build()
            .list()
            .iter()
            .map(|s| s.text().to_owned())
            .collect();
        assert_eq!(texts, ["!minecraft:player"]);
    }

    #[test]
    fn split_drops_trailing_empty_fields() {
        assert_eq!(java_split_spaces("1 "), ["1"]);
        assert_eq!(java_split_spaces("1  2"), ["1", "", "2"]);
    }
}
