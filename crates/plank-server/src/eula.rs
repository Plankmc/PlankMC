//! The `eula.txt` gate the official server checks before it starts, and Paper's bypass.
//!
//! The official server reads `eula.txt` from its working directory before it opens the
//! world (and, on a first start, before it downloads its server jar). A missing or
//! unreadable file is written with `eula=false` first. Unless the file says `eula=true`,
//! the server logs one message and stops. Paper keeps the gate and also accepts the
//! `com.mojang.eula.agree` system property; Plank reads it from the environment.

use std::path::Path;

use tracing::{info, warn};

/// The name of the agreement file, in the server directory (next to `server.properties`).
pub const EULA_FILE: &str = "eula.txt";

/// The EULA page named in a new `eula.txt` and in Paper's bypass warning.
pub const EULA_URL: &str = "https://aka.ms/MinecraftEULA";

/// Paper's system property (an environment variable for Plank) that accepts the EULA.
pub const AGREE_PROPERTY: &str = "com.mojang.eula.agree";

/// The official message logged when the EULA is not accepted.
const NEED_AGREEMENT: &str =
    "You need to agree to the EULA in order to run the server. Go to eula.txt for more info.";

/// The refusal of a start whose EULA was not accepted. [`check`] has already written
/// `eula.txt` and logged the official message when this is returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EulaNotAccepted;

impl std::fmt::Display for EulaNotAccepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the EULA was not accepted")
    }
}

impl std::error::Error for EulaNotAccepted {}

/// Whether `error` is the refusal of [`EulaNotAccepted`].
pub fn not_accepted(error: &anyhow::Error) -> bool {
    error.downcast_ref::<EulaNotAccepted>().is_some()
}

/// Checks `dir/eula.txt` (the server directory) and returns whether the server may start.
///
/// The file is read like the official `Eula` class: `eula=true` (any case) accepts; a
/// missing, unreadable or malformed file is replaced with the official defaults
/// (`eula=false`) and refuses. Paper's [`AGREE_PROPERTY`] accepts without looking at the
/// file, but the file is still read and written first, as Paper builds its `Eula` before it
/// checks the property.
pub fn check(dir: &Path) -> bool {
    let agreed_by_property =
        std::env::var(AGREE_PROPERTY).is_ok_and(|value| value.eq_ignore_ascii_case("true"));
    check_with(dir, agreed_by_property)
}

/// [`check`] with the property decision injected, so tests never touch the environment.
fn check_with(dir: &Path, agreed_by_property: bool) -> bool {
    let path = dir.join(EULA_FILE);
    let agreed = read(&path).unwrap_or_else(|| {
        // The official `readFile` warns that loading failed, then `saveDefaults` warns
        // again only if saving fails too.
        warn!("Failed to load {}", path.display());
        save_defaults(&path);
        false
    });
    if agreed_by_property {
        warn!("You have used the command line EULA agreement flag.");
        warn!(
            "By using this setting you are indicating your agreement to Mojang's EULA \
             ({EULA_URL})."
        );
        warn!(
            "If you do not agree to the above EULA please stop your server and remove this \
             flag immediately."
        );
        true
    } else {
        if !agreed {
            info!("{NEED_AGREEMENT}");
        }
        agreed
    }
}

/// The file's `eula` value, or `None` when it cannot be read or parsed (the caller then
/// writes the defaults). Only the exact value `true` (any case) accepts, like Java's
/// `Boolean.parseBoolean`.
fn read(path: &Path) -> Option<bool> {
    let bytes = std::fs::read(path).ok()?;
    // Java's `Properties.load` reads ISO-8859-1, not UTF-8.
    let text: String = bytes.iter().map(|&byte| char::from(byte)).collect();
    // `Properties.load` ends lines at `\n`, `\r\n` or `\r`.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if has_malformed_escape(&text) {
        return None;
    }
    let properties = plank_config::Properties::parse(&text);
    Some(
        properties
            .get("eula")
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
    )
}

/// Writes what Java's `Properties.store` writes for the official defaults: the agreement
/// comment with the EULA URL, a date comment, then `eula=false`.
fn save_defaults(path: &Path) {
    let text = format!(
        "#By changing the setting below to TRUE you are indicating your agreement to our EULA \
         ({EULA_URL}).\n#{}\neula=false\n",
        date_comment()
    );
    if let Err(error) = std::fs::write(path, text) {
        warn!("Failed to save {}: {error}", path.display());
    }
}

/// The current time as Java's `Date.toString` writes it ("Sat Dec 19 12:34:56 UTC 2026"), the
/// second comment line of a stored properties file. Java prints the zone's abbreviation; at a
/// non-zero offset Plank prints `GMT+HH:MM` instead.
fn date_comment() -> String {
    use time::OffsetDateTime;

    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let offset = now.offset().whole_seconds();
    let zone = if offset == 0 {
        "UTC".to_owned()
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.unsigned_abs() / 60;
        format!("GMT{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    };
    format!(
        "{} {} {:02} {:02}:{:02}:{:02} {zone} {}",
        WEEKDAYS[usize::from(now.weekday().number_days_from_monday())],
        MONTHS[usize::from(u8::from(now.month())) - 1],
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.year()
    )
}

/// Whether Java's `Properties.load` would reject `text`: a `\u` escape needs four hex
/// digits. Comments are decided per natural line first: a comment line is skipped whole
/// and never continued by a trailing backslash, while other lines join on an odd number
/// of trailing backslashes before their escapes are read.
fn has_malformed_escape(text: &str) -> bool {
    let mut logical = String::new();
    let mut continuing = false;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if !continuing {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') || trimmed.starts_with('!') {
                continue;
            }
            logical.clear();
        }
        let line = if continuing { line.trim_start() } else { line };
        // An odd number of trailing backslashes continues the line.
        let trailing = line.chars().rev().take_while(|&c| c == '\\').count();
        if trailing % 2 == 1 {
            logical.push_str(&line[..line.len() - 1]);
            continuing = true;
            continue;
        }
        logical.push_str(line);
        if malformed_in(&logical) {
            return true;
        }
        logical.clear();
        continuing = false;
    }
    continuing && malformed_in(&logical)
}

/// Whether one logical line has a `\u` escape that is not four hex digits.
fn malformed_in(line: &str) -> bool {
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            continue;
        }
        if chars.next() != Some('u') {
            continue;
        }
        let hex: String = chars.by_ref().take(4).collect();
        if hex.chars().count() != 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    #[derive(Clone, Default)]
    struct LogBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for LogBuf {
        type Writer = LogBuf;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// Runs `body` with tracing captured, returning what was logged.
    fn captured(body: impl FnOnce()) -> String {
        let buf = LogBuf::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .without_time()
            .with_level(false)
            .with_target(false)
            .finish();
        tracing::subscriber::with_default(subscriber, body);
        String::from_utf8(buf.0.lock().unwrap().clone()).unwrap()
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// The official default file: agreement comment, date comment, `eula=false`.
    fn assert_defaults(path: &Path) {
        let text = fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert_eq!(
            lines[0],
            "#By changing the setting below to TRUE you are indicating your agreement to our \
             EULA (https://aka.ms/MinecraftEULA)."
        );
        assert!(lines[1].starts_with('#'), "{text}");
        assert!(
            lines[1].contains(&time::OffsetDateTime::now_utc().year().to_string()),
            "{text}"
        );
        assert_eq!(lines[2], "eula=false");
        assert!(text.ends_with('\n'), "{text}");
    }

    #[test]
    fn a_missing_file_is_written_with_the_official_defaults() {
        let dir = dir();
        assert!(!check_with(dir.path(), false));
        assert_defaults(&dir.path().join(EULA_FILE));
    }

    #[test]
    fn eula_false_is_refused_and_the_file_is_kept() {
        let dir = dir();
        let path = dir.path().join(EULA_FILE);
        let text = "#Minecraft EULA\n#Sat Dec 19 12:00:00 UTC 2026\neula=false\n";
        fs::write(&path, text).unwrap();
        assert!(!check_with(dir.path(), false));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn eula_true_is_accepted_in_any_case() {
        for value in ["true", "TRUE", "True"] {
            let dir = dir();
            fs::write(dir.path().join(EULA_FILE), format!("eula={value}\n")).unwrap();
            assert!(check_with(dir.path(), false), "eula={value}");
        }
    }

    #[test]
    fn a_malformed_file_is_rewritten_and_refused() {
        let dir = dir();
        let path = dir.path().join(EULA_FILE);
        fs::write(&path, "eula=\\uZZZZ\n").unwrap();
        assert!(!check_with(dir.path(), false));
        assert_defaults(&path);
    }

    #[test]
    fn a_missing_key_or_a_non_boolean_is_refused() {
        for text in ["motd=hi\n", "eula=yes\n", "eula=\n"] {
            let dir = dir();
            let path = dir.path().join(EULA_FILE);
            fs::write(&path, text).unwrap();
            assert!(!check_with(dir.path(), false), "{text:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "kept");
        }
    }

    #[test]
    fn a_comment_with_a_bad_escape_is_not_malformed() {
        let dir = dir();
        let path = dir.path().join(EULA_FILE);
        fs::write(&path, "#\\uZZZZ\neula=true\n").unwrap();
        assert!(check_with(dir.path(), false));
    }

    /// A file that cannot be read logs the load failure first, then the defaults are
    /// written (the official `readFile` warns, then `saveDefaults`); a path that cannot
    /// be written either logs the save failure after it.
    #[test]
    fn a_failed_load_warns_before_the_defaults() {
        let dir1 = dir();
        let path = dir1.path().join(EULA_FILE);
        let text = captured(|| assert!(!check_with(dir1.path(), false)));
        assert!(
            text.contains(&format!("Failed to load {}", path.display())),
            "{text}"
        );
        assert_defaults(&path);

        let dir2 = dir();
        let path = dir2.path().join(EULA_FILE);
        fs::create_dir(&path).unwrap();
        let text = captured(|| assert!(!check_with(dir2.path(), false)));
        assert!(
            text.contains(&format!("Failed to load {}", path.display())),
            "load: {text}"
        );
        assert!(
            text.contains(&format!("Failed to save {}", path.display())),
            "save: {text}"
        );
        let load_at = text.find("Failed to load").unwrap();
        let save_at = text.find("Failed to save").unwrap();
        assert!(load_at < save_at, "{text}");
    }

    /// A comment line is never continued, even by a trailing backslash (`Properties.load`
    /// natural lines): the malformed escape on the next line is a load failure, so the
    /// file is replaced with the defaults like any other malformed file.
    #[test]
    fn a_comment_backslash_does_not_hide_a_malformed_property() {
        let dir1 = dir();
        let path = dir1.path().join(EULA_FILE);
        fs::write(&path, "# note\\\neula=\\uZZZZ\n").unwrap();
        assert!(!check_with(dir1.path(), false));
        assert_defaults(&path);
    }

    #[test]
    fn paper_property_accepts_even_when_the_file_says_false() {
        let dir = dir();
        let path = dir.path().join(EULA_FILE);
        fs::write(&path, "eula=false\n").unwrap();
        assert!(check_with(dir.path(), true));
        assert_eq!(fs::read_to_string(&path).unwrap(), "eula=false\n");
    }

    #[test]
    fn paper_property_still_creates_a_missing_file() {
        let dir = dir();
        assert!(check_with(dir.path(), true));
        assert_defaults(&dir.path().join(EULA_FILE));
    }
}
