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
/// The M11d hive digest: `<fixture>:<label>` keys (BE).
const HIVE: &str = include_str!("testdata/hive.digest");
/// The pet trace case text copied from the oracle harness (H and T lines).
const TRACE_PETS: &str = include_str!("testdata/trace_d_pets.txt");
/// The fox trace case text copied from the oracle harness (H, T and U lines).
const TRACE_FOX: &str = include_str!("testdata/trace_d_fox.txt");
/// The turtle trace case text copied from the oracle harness (H, T and U lines).
const TRACE_TURTLE: &str = include_str!("testdata/trace_d_turtle.txt");
/// The wolf breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_WOLF: &str = include_str!("testdata/breed_d_wolf.txt");
/// The llama trace case text copied from the oracle harness (H, T and U lines).
const TRACE_LLAMA: &str = include_str!("testdata/trace_d_llama.txt");
/// The fox breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_FOX: &str = include_str!("testdata/breed_d_fox.txt");
/// The frog breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_FROG: &str = include_str!("testdata/breed_d_frog.txt");
/// The frog, tadpole and allay brain trace case text copied from the oracle harness
/// (T lines).
const TRACE_BRAIN: &str = include_str!("testdata/trace_d_brain.txt");
/// The polar bear trace case text copied from the oracle harness (H, T and U lines).
const TRACE_POLAR: &str = include_str!("testdata/trace_d_polar.txt");

/// The brain trace lines by digest key `<fixture>:<mob>:<case>:<tick>`.
pub fn brain_trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| {
        TRACE_BRAIN
            .lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.splitn(6, ' ').collect();
                let [_tag, fx, mob, case, tick, _rest] = fields.as_slice() else {
                    return None;
                };
                Some((format!("{fx}:{mob}:{case}:{tick}"), line.to_owned()))
            })
            .collect()
    })
}

/// One frog breed case: the two parents' seeded randoms, their pre-breed variant and long
/// jump cooldown, the outcome, the experience orb's value and the parents' post-breed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrogBreedRecord {
    /// The `B` line's parent A random, parent B random and level random seeds.
    pub seeds: (i64, i64, i64),
    /// Parent A's and B's variant keys (`P` lines).
    pub variants: (String, String),
    /// Parent A's and B's `long_jump_cooling_down` values (`P` lines).
    pub cooldowns: (i32, i32),
    /// The `O` line's outcome and extras.
    pub outcome: String,
    /// The experience orb's `Value` (`E` line), if any.
    pub orb_value: Option<i16>,
    /// The `Q` lines' state text of A and B.
    pub states: (String, String),
}

/// Extracts the text after `key` up to the first `,` or `}`.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.split_once(key)?.1;
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

/// The frog breed records by case seed.
pub fn frog_breed_records() -> &'static std::collections::BTreeMap<i64, FrogBreedRecord> {
    static RECORDS: std::sync::OnceLock<std::collections::BTreeMap<i64, FrogBreedRecord>> =
        std::sync::OnceLock::new();
    RECORDS.get_or_init(|| {
        #[derive(Default)]
        struct Partial {
            seeds: Option<(i64, i64, i64)>,
            variants: [Option<String>; 2],
            cooldowns: [Option<i32>; 2],
            outcome: Option<String>,
            orb_value: Option<i16>,
            states: [Option<String>; 2],
        }
        let mut partials: std::collections::BTreeMap<i64, Partial> =
            std::collections::BTreeMap::new();
        for line in BREED_FROG.lines() {
            let fields: Vec<&str> = line.splitn(4, ' ').collect();
            let [tag, _species, seed, rest] = fields.as_slice() else {
                continue;
            };
            let Ok(seed) = seed.parse::<i64>() else {
                continue;
            };
            let entry = partials.entry(seed).or_default();
            match *tag {
                "B" => {
                    let mut seeds = [None; 3];
                    for part in rest.split(' ') {
                        let Some((key, value)) = part.split_once('=') else {
                            continue;
                        };
                        let slot = match key {
                            "pa" => 0,
                            "pb" => 1,
                            "pl" => 2,
                            _ => continue,
                        };
                        seeds[slot] = u64::from_str_radix(value, 16).ok();
                    }
                    entry.seeds = match seeds {
                        [Some(a), Some(b), Some(l)] => {
                            Some((a.cast_signed(), b.cast_signed(), l.cast_signed()))
                        }
                        _ => None,
                    };
                }
                "P" => {
                    let side = usize::from(rest.starts_with('B'));
                    entry.variants[side] = field(rest, "variant:").map(str::to_owned);
                    entry.cooldowns[side] =
                        field(rest, "long_jump_cooling_down:{value:").and_then(|v| v.parse().ok());
                }
                "O" => entry.outcome = Some((*rest).to_owned()),
                "E" => {
                    entry.orb_value =
                        field(rest, "Value:").and_then(|v| v.trim_end_matches('s').parse().ok());
                }
                "Q" => {
                    let side = usize::from(rest.starts_with('B'));
                    entry.states[side] = Some((*rest).to_owned());
                }
                _ => {}
            }
        }
        partials
            .into_iter()
            .filter_map(|(seed, p)| {
                Some((
                    seed,
                    FrogBreedRecord {
                        seeds: p.seeds?,
                        variants: (p.variants[0].clone()?, p.variants[1].clone()?),
                        cooldowns: (p.cooldowns[0]?, p.cooldowns[1]?),
                        outcome: p.outcome?,
                        orb_value: p.orb_value,
                        states: (p.states[0].clone()?, p.states[1].clone()?),
                    },
                ))
            })
            .collect()
    })
}

/// The turtle breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_TURTLE: &str = include_str!("testdata/breed_d_turtle.txt");
/// The llama breed records copied from the oracle harness (B, P, O, E, Q, R lines).
const BREED_LLAMA: &str = include_str!("testdata/breed_d_llama.txt");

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

/// The llama breed records, by case seed: every case line in order.
pub fn llama_breed_records() -> &'static std::collections::BTreeMap<i64, Vec<String>> {
    static RECORDS: std::sync::OnceLock<std::collections::BTreeMap<i64, Vec<String>>> =
        std::sync::OnceLock::new();
    RECORDS.get_or_init(|| breed_records_of(BREED_LLAMA))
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

/// The oracle `T` and `U` lines of the llama cases, keyed like [`trace_lines`].
pub fn llama_trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| case_lines(TRACE_LLAMA))
}

/// The oracle `T` and `U` lines of the polar bear cases, keyed like [`trace_lines`].
pub fn polar_bear_trace_lines() -> &'static std::collections::BTreeMap<String, String> {
    static LINES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    LINES.get_or_init(|| case_lines(TRACE_POLAR))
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

/// The eight M11d digests with their documented key kinds and exact committed counts.
const FIXTURES: [Fixture; 8] = [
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
    Fixture {
        name: "hive",
        text: HIVE,
        prefixes: &["dm_hive:"],
        entries: 4,
    },
];

/// The spawn digest's entries by key: the `R` placement lines (BE's bee lines among them).
pub fn spawn_digest() -> &'static std::collections::BTreeMap<String, String> {
    static ENTRIES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    ENTRIES.get_or_init(|| parse("spawn_d", SPAWN).unwrap_or_default())
}

/// The hive digest's entries by `<fixture>:<label>` key (BE's oracle).
pub fn hive_digest() -> &'static std::collections::BTreeMap<String, String> {
    static ENTRIES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    ENTRIES.get_or_init(|| parse("hive", HIVE).unwrap_or_default())
}

/// The trace digest's entries by key: the raw `T`/`U` line hashes (the bee's `U` lines are
/// hashed as they are, BE).
pub fn trace_digest() -> &'static std::collections::BTreeMap<String, String> {
    static ENTRIES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    ENTRIES.get_or_init(|| parse("trace_d", TRACE).unwrap_or_default())
}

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
