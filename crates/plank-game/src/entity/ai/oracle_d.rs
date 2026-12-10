//! The M11d oracle digests (`testdata/mobdata_d.digest`, `spawn_d.digest`, `trace_d.digest`,
//! `breed.digest`, `minecart.digest`, `boat.digest`, `rootvehicle.digest`) and their format
//! smoke check.
//!
//! Each digest line is `<key> <hash>`: the key names one oracle line (see each file's header),
//! the hash is the first eight bytes of the SHA-256 of that line, in hex. Lines whose first
//! non-blank character is `#` are comments and are ignored, and a key may contain spaces (the
//! hash is the last field). This module is test only: it loads the committed files and checks
//! their shape. The consumer packages assert their own keys.
//!
//! This parser is deliberately separate from `path::fixture::load_digests`, which splits on the
//! first space (so it cannot read a key with spaces) and keeps comment lines as entries.

/// The M11d mob data digest: `A`, `N` and `S` lines of the 31 M11d kinds.
const MOBDATA: &str = include_str!("testdata/mobdata_d.digest");
/// The M11d spawn digest: `R` and `C` lines of the `ds_` fixtures.
const SPAWN: &str = include_str!("testdata/spawn_d.digest");
/// The M11d trace digest: `T` and `U` lines of the `dt_` fixtures.
const TRACE: &str = include_str!("testdata/trace_d.digest");
/// The M11d breeding digest: `<species>:<seed>` keys.
const BREED: &str = include_str!("testdata/breed.digest");
/// The M11d minecart digest: `<fixture>:<label>` keys.
const MINECART: &str = include_str!("testdata/minecart.digest");
/// The M11d boat digest: `<fixture>:<label>` keys (BT).
const BOAT: &str = include_str!("testdata/boat.digest");
/// The M11d `RootVehicle` digest: `<fixture>:<label>` keys, the boat case included (BT).
const ROOTVEHICLE: &str = include_str!("testdata/rootvehicle.digest");
/// The pet trace case text copied from the oracle harness (H and T lines).
const TRACE_PETS: &str = include_str!("testdata/trace_d_pets.txt");
/// The fox trace case text copied from the oracle harness (H, T and U lines).
const TRACE_FOX: &str = include_str!("testdata/trace_d_fox.txt");
/// The turtle trace case text copied from the oracle harness (H, T and U lines).
const TRACE_TURTLE: &str = include_str!("testdata/trace_d_turtle.txt");
/// The wolf breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_WOLF: &str = include_str!("testdata/breed_d_wolf.txt");
/// The fox breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_FOX: &str = include_str!("testdata/breed_d_fox.txt");
/// The turtle breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_TURTLE: &str = include_str!("testdata/breed_d_turtle.txt");

/// The wolf breed records, by case seed: every case line in order.
pub fn breed_records() -> &'static std::collections::BTreeMap<i64, Vec<String>> {
    static RECORDS: std::sync::OnceLock<std::collections::BTreeMap<i64, Vec<String>>> =
        std::sync::OnceLock::new();
    RECORDS.get_or_init(|| breed_records_of(BREED_WOLF))
}

/// The fox breed records, by case seed: every case line in order.
pub fn fox_breed_records() -> &'static std::collections::BTreeMap<i64, Vec<String>> {
    static RECORDS: std::sync::OnceLock<std::collections::BTreeMap<i64, Vec<String>>> =
        std::sync::OnceLock::new();
    RECORDS.get_or_init(|| breed_records_of(BREED_FOX))
}

/// The turtle breed records, by case seed: every case line in order.
pub fn turtle_breed_records() -> &'static std::collections::BTreeMap<i64, Vec<String>> {
    static RECORDS: std::sync::OnceLock<std::collections::BTreeMap<i64, Vec<String>>> =
        std::sync::OnceLock::new();
    RECORDS.get_or_init(|| breed_records_of(BREED_TURTLE))
}

/// The breed records of a copied case text, by case seed: a `B <species> <seed>` line starts
/// a record and every line up to the next one belongs to it.
fn breed_records_of(text: &'static str) -> std::collections::BTreeMap<i64, Vec<String>> {
    let mut records: std::collections::BTreeMap<i64, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut current = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("B ")
            && let Some(seed) = rest.split(' ').nth(1).and_then(|seed| seed.parse().ok())
        {
            current = Some(seed);
            records.insert(seed, Vec::new());
        }
        if let Some(record) = current.and_then(|seed| records.get_mut(&seed)) {
            record.push(line.to_owned());
        }
    }
    records
}

/// The oracle `T` and `U` lines of the pet trace cases, keyed as the digest keys them:
/// `<fixture>:<mob>:<case>:<tick>` for a `T` line and
/// `<fixture>:<mob>:<case>:U:goal:<priority>:<Goal>#<n>` for a `U` line (`n` counts the same
/// goal name at that priority within the case).
pub fn trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| case_lines(TRACE_PETS))
}

/// The oracle `T` and `U` lines of the fox cases (H, T and U lines), keyed like
/// [`trace_lines`].
pub fn fox_trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| case_lines(TRACE_FOX))
}

/// The oracle `T` and `U` lines of the turtle case, keyed like [`trace_lines`].
pub fn turtle_trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| case_lines(TRACE_TURTLE))
}

/// The oracle `T` and `U` lines of a copied case text, keyed as the digest keys them:
/// `<fixture>:<mob>:<case>:<tick>` for a `T` line and
/// `<fixture>:<mob>:<case>:U:goal:<priority>:<Goal>#<n>` for a `U` line (`n` counts the same
/// goal name at that priority within the case).
fn case_lines(text: &'static str) -> std::collections::BTreeMap<String, String> {
    let mut lines = std::collections::BTreeMap::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.splitn(7, ' ').collect();
        match fields.as_slice() {
            ["T", fx, mob, case, tick, ..] => {
                lines.insert(format!("{fx}:{mob}:{case}:{tick}"), line.to_owned());
            }
            [
                "U",
                fx,
                mob,
                case,
                label @ ("goal" | "target"),
                priority,
                rest,
            ] => {
                let goal = rest.split(' ').next().unwrap_or("");
                let priority = priority.strip_prefix("p=").unwrap_or(priority);
                let counter = format!("{fx}:{mob}:{case}:{label}:{priority}:{goal}");
                let n = seen.entry(counter).or_insert(0);
                *n += 1;
                lines.insert(
                    format!("{fx}:{mob}:{case}:U:{label}:{priority}:{goal}#{n}"),
                    line.to_owned(),
                );
            }
            _ => {}
        }
    }
    lines
}

/// A committed digest and the shape it must keep.
struct Fixture {
    /// The file name without its extension, for error messages.
    name: &'static str,
    /// The file contents.
    text: &'static str,
    /// Accepted key prefixes; a key must start with one of them when the list is not empty.
    prefixes: &'static [&'static str],
    /// The exact number of committed entries.
    entries: usize,
}

/// The seven M11d digests with their documented key kinds and exact committed counts.
const FIXTURES: [Fixture; 7] = [
    Fixture {
        name: "mobdata_d",
        text: MOBDATA,
        prefixes: &["A ", "N ", "S "],
        entries: 620,
    },
    Fixture {
        name: "spawn_d",
        text: SPAWN,
        prefixes: &["R ", "C "],
        entries: 1120,
    },
    Fixture {
        name: "trace_d",
        text: TRACE,
        prefixes: &["dt_flat:", "dt_brain:", "dt_water:"],
        entries: 2780,
    },
    Fixture {
        name: "breed",
        text: BREED,
        prefixes: &[],
        entries: 832,
    },
    Fixture {
        name: "minecart",
        text: MINECART,
        prefixes: &["dm_track:"],
        entries: 8,
    },
    Fixture {
        name: "boat",
        text: BOAT,
        prefixes: &["dm_boat:"],
        entries: 13,
    },
    Fixture {
        name: "rootvehicle",
        text: ROOTVEHICLE,
        prefixes: &["dm_rootveh:"],
        entries: 3,
    },
];

/// Parses a digest into its entries, keyed by the oracle line's key.
///
/// Blank lines and comments are skipped. The hash is the last space-separated field, so a key
/// may contain spaces; it must be 16 hex digits. Keys must be unique. The error names the file
/// and the one-based line number.
fn parse(name: &str, text: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut entries = std::collections::BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((key, hash)) = line.rsplit_once(' ') else {
            return Err(format!(
                "{name}:{number}: expected `<key> <hash>`, got {line:?}"
            ));
        };
        let key = key.trim_end();
        if key.is_empty() {
            return Err(format!("{name}:{number}: empty key: {line:?}"));
        }
        if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "{name}:{number}: hash must be 16 hex digits, got {hash:?}: {line:?}"
            ));
        }
        if let Some(previous) = entries.insert(key.to_owned(), hash.to_owned()) {
            return Err(format!(
                "{name}:{number}: duplicate key {key:?} (already hashed as {previous})"
            ));
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed 16-hex-digit hash.
    const HASH: &str = "0123456789abcdef";

    /// Every committed digest parses, has unique keys of the documented kinds and the exact
    /// documented count.
    #[test]
    fn m11d_or_d_digests_are_well_formed() {
        for fixture in &FIXTURES {
            let entries =
                parse(fixture.name, fixture.text).unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(entries.len(), fixture.entries, "{}", fixture.name);
            for key in entries.keys() {
                assert!(
                    fixture.prefixes.is_empty()
                        || fixture
                            .prefixes
                            .iter()
                            .copied()
                            .any(|prefix| key.starts_with(prefix)),
                    "{}: unexpected key: {key}",
                    fixture.name
                );
            }
        }
    }

    /// Comment lines (with or without a space after `#`, indented or not) and blank lines are
    /// ignored.
    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let text = format!("# header\n#\n\n  # indented comment\nA allay {HASH}\n");
        let entries = parse("t", &text).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.get("A allay").map(String::as_str), Some(HASH));
    }

    /// A key may contain spaces: the hash is the last field.
    #[test]
    fn keys_with_spaces_are_supported() {
        let entries = parse("t", &format!("S allay easy 0 {HASH}\n")).unwrap();
        assert_eq!(
            entries.get("S allay easy 0").map(String::as_str),
            Some(HASH)
        );
    }

    /// A hash that is not sixteen hex digits is rejected with the file, line and text.
    #[test]
    fn malformed_hashes_are_rejected() {
        for hash in [
            "0123",
            "0123456789abcde",
            "0123456789abcdeg",
            "0123456789abcdef0",
        ] {
            let error = parse("t", &format!("A allay {hash}\n")).unwrap_err();
            assert!(error.starts_with("t:1:"), "{error}");
            assert!(error.contains("16 hex digits"), "{error}");
        }
    }

    /// A line without a hash field is rejected with the expected shape.
    #[test]
    fn a_line_without_a_separator_is_rejected() {
        let error = parse("t", "Aallay\n").unwrap_err();
        assert!(error.starts_with("t:1:"), "{error}");
        assert!(error.contains("expected `<key> <hash>`"), "{error}");
    }

    /// A repeated key is rejected, naming the key and both hashes.
    #[test]
    fn duplicate_keys_are_rejected() {
        let text = format!("A allay {HASH}\nA allay fedcba9876543210\n");
        let error = parse("t", &text).unwrap_err();
        assert!(error.starts_with("t:2:"), "{error}");
        assert!(error.contains("duplicate key \"A allay\""), "{error}");
        assert!(error.contains(HASH), "{error}");
    }

    /// The copied pet case text parses: 64 wolf breed records with their nine lines each and
    /// the trace lines under the digest's keys.
    #[test]
    fn pet_case_text_parses() {
        let breed = breed_records();
        assert_eq!(breed.len(), 64);
        assert!(
            breed.values().all(|record| record.len() == 9),
            "B, two P, O, two E, two Q and R"
        );
        let trace = trace_lines();
        assert!(trace.contains_key("dt_flat:wolf:0:0"));
        assert!(trace.contains_key("dt_flat:wolf:13:U:goal:1:FloatGoal#1"));
        assert!(trace.contains_key("dt_flat:cat:1:100"));
        assert!(trace.contains_key("dt_flat:ocelot:2:100"));
    }
}
