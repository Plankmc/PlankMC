//! Paper-style console and file logging: `[HH:MM:SS INFO]: message`.
//!
//! The file follows Paper's log4j setup: `logs/latest.log` rolls into
//! `logs/yyyy-MM-dd-N.log.gz` at every start and every day change, keeping at most 1000
//! rolled files. Line timestamps stay time-only, as in Paper's patterns; the date of a
//! rolled file is its file name.

use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use time::macros::format_description;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{FilterFn, filter_fn};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

/// The most rolled logs kept (Paper's rollover strategy maximum).
const MAX_ROLLED_LOGS: usize = 1000;

/// Today as `yyyy-MM-dd` in local time (UTC when the local offset is unavailable).
fn today() -> String {
    OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(format_description!("[year]-[month]-[day]"))
        .unwrap_or_default()
}

/// Gzips `logs/latest.log` to `logs/{date}-{n}.log.gz` with the first free `n`, and removes
/// the plain file. Returns the rolled path, or `None` when there was nothing to roll.
fn roll_latest(dir: &Path, date: &str) -> io::Result<Option<PathBuf>> {
    let latest = dir.join("latest.log");
    if !latest.is_file() {
        return Ok(None);
    }
    let mut index = 1;
    let dest = loop {
        let dest = dir.join(format!("{date}-{index}.log.gz"));
        if !dest.exists() {
            break dest;
        }
        index += 1;
    };
    let mut input = std::fs::File::open(&latest)?;
    let output = std::fs::File::create(&dest)?;
    let mut encoder = flate2::write::GzEncoder::new(output, flate2::Compression::default());
    io::copy(&mut input, &mut encoder)?;
    encoder.finish()?;
    std::fs::remove_file(&latest)?;
    Ok(Some(dest))
}

/// Deletes the oldest rolled logs (`yyyy-MM-dd-N.log.gz`, by date then numeric index) until
/// at most `max` remain. Other files are never touched.
fn prune_rolled(dir: &Path, max: usize) -> io::Result<()> {
    let mut rolled: Vec<(String, usize, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name.strip_suffix(".log.gz") else {
            continue;
        };
        let Some((date, index)) = stem.rsplit_once('-') else {
            continue;
        };
        let Ok(index) = index.parse::<usize>() else {
            continue;
        };
        if date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-' {
            rolled.push((date.to_owned(), index, entry.path()));
        }
    }
    rolled.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    while rolled.len() > max {
        let oldest = rolled.remove(0);
        std::fs::remove_file(oldest.2)?;
    }
    Ok(())
}

/// The `latest.log` writer: rolls the file gzipped when the local date changes.
struct RollingWriter {
    dir: PathBuf,
    date: String,
    file: Option<std::fs::File>,
}

impl RollingWriter {
    fn new(dir: &Path, date: &str) -> io::Result<Self> {
        let file = std::fs::File::create(dir.join("latest.log"))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            date: date.to_owned(),
            file: Some(file),
        })
    }

    fn roll_if_date_changed(&mut self, today: &str) -> io::Result<()> {
        if today == self.date {
            return Ok(());
        }
        self.file = None;
        roll_latest(&self.dir, today)?;
        prune_rolled(&self.dir, MAX_ROLLED_LOGS)?;
        self.file = Some(std::fs::File::create(self.dir.join("latest.log"))?);
        today.clone_into(&mut self.date);
        Ok(())
    }
}

impl Write for RollingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.roll_if_date_changed(&today())?;
        match &mut self.file {
            Some(file) => file.write(buf),
            None => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "log file is closed",
            )),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// Keeps the line editor's messages below warnings out of the log, whatever `PLANK_LOG` says.
/// On Windows it logs one for each line it is handed to show, and that message would be such
/// a line again, without end.
fn without_editor_chatter() -> FilterFn<impl Fn(&Metadata<'_>) -> bool> {
    filter_fn(|metadata| {
        !metadata.target().starts_with("rustyline") || *metadata.level() <= Level::WARN
    })
}

/// The time of day as `HH:MM:SS`, in local time (UTC when the local offset is unavailable).
pub(crate) fn clock() -> String {
    OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(format_description!("[hour]:[minute]:[second]"))
        .unwrap_or_default()
}

/// Formats events like Paper's console.
struct PaperFormat;

impl<S, N> FormatEvent<S, N> for PaperFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let clock = clock();
        write!(writer, "[{clock} {}]: ", event.metadata().level())?;
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// The log as the console shows it: without escape codes, as in the file.
fn console_layer<S, W>(writer: W) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'w> MakeWriter<'w> + 'static,
{
    tracing_subscriber::fmt::layer()
        .event_format(PaperFormat)
        .with_ansi(false)
        .with_writer(writer)
}

/// Installs console logging plus `logs/latest.log` under `dir`. Returns a guard that must be
/// kept alive for the file writer to flush.
pub fn init(dir: &Path) -> std::io::Result<tracing_appender::non_blocking::WorkerGuard> {
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs)?;
    // Paper's startup roll: the previous run's latest.log becomes the next dated gz,
    // instead of replacing an older one.
    let _ = roll_latest(&logs, &today());
    let _ = prune_rolled(&logs, MAX_ROLLED_LOGS);
    let (file, guard) = tracing_appender::non_blocking(RollingWriter::new(&logs, &today())?);

    let filter = EnvFilter::try_from_env("PLANK_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(without_editor_chatter())
        .with(console_layer(crate::console::LogOutput))
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(PaperFormat)
                .with_ansi(false)
                .with_writer(file),
        )
        .init();
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "plank-logging-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn gunzip(path: &Path) -> String {
        let mut decoder = flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap());
        let mut text = String::new();
        std::io::Read::read_to_string(&mut decoder, &mut text).unwrap();
        text
    }

    #[test]
    fn no_setting_lets_the_line_editor_log_below_warnings() {
        let log = tracing_subscriber::registry()
            .with(EnvFilter::new("trace,rustyline=trace"))
            .with(without_editor_chatter());
        tracing::subscriber::with_default(log, || {
            assert!(!tracing::enabled!(target: "rustyline", Level::DEBUG));
            assert!(!tracing::enabled!(target: "rustyline::tty", Level::INFO));
            assert!(tracing::enabled!(target: "rustyline", Level::WARN));
            assert!(tracing::enabled!(target: "plank_server", Level::TRACE));
        });
    }

    /// Fields are written as plain text: no escape code reaches a console, a pipe or a file
    /// that the console's output is redirected to.
    #[test]
    fn the_console_writes_fields_without_escape_codes() {
        use std::sync::{Arc, Mutex};

        struct Shown(Arc<Mutex<Vec<u8>>>);
        impl Write for Shown {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let shown = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&shown);
        let log =
            tracing_subscriber::registry().with(console_layer(move || Shown(Arc::clone(&into))));
        tracing::subscriber::with_default(log, || tracing::info!(count = 2, "loaded the key set"));

        let shown = String::from_utf8(shown.lock().unwrap().clone()).unwrap();
        assert!(
            shown.ends_with("]: loaded the key set count=2\n"),
            "{shown:?}"
        );
        assert!(!shown.contains('\x1b'), "{shown:?}");
    }

    #[test]
    fn startup_roll_gzips_latest_to_the_dated_name() {
        let dir = tempdir("roll");
        std::fs::write(dir.join("latest.log"), "first run\n").unwrap();
        let rolled = roll_latest(&dir, "2026-12-19").unwrap().expect("rolled");
        assert_eq!(rolled, dir.join("2026-12-19-1.log.gz"));
        assert!(!dir.join("latest.log").exists(), "latest starts fresh");
        assert_eq!(gunzip(&rolled), "first run\n");
        // A second roll the same day takes the next index; earlier logs stay.
        std::fs::write(dir.join("latest.log"), "second run\n").unwrap();
        let rolled = roll_latest(&dir, "2026-12-19").unwrap().expect("rolled");
        assert_eq!(rolled, dir.join("2026-12-19-2.log.gz"));
        assert_eq!(gunzip(&dir.join("2026-12-19-1.log.gz")), "first run\n");
        assert_eq!(gunzip(&rolled), "second run\n");
        // Nothing to roll: no file appears.
        assert!(roll_latest(&dir, "2026-12-19").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_the_newest_rolled_logs() {
        let dir = tempdir("prune");
        for (date, index) in [
            ("2026-12-17", 1),
            ("2026-12-18", 1),
            ("2026-12-18", 10),
            ("2026-12-19", 2),
        ] {
            std::fs::write(dir.join(format!("{date}-{index}.log.gz")), b"x").unwrap();
        }
        std::fs::write(dir.join("latest.log"), b"current").unwrap();
        std::fs::write(dir.join("notes.txt"), b"keep me").unwrap();
        prune_rolled(&dir, 2).unwrap();
        assert!(!dir.join("2026-12-17-1.log.gz").exists());
        assert!(!dir.join("2026-12-18-1.log.gz").exists());
        assert!(
            dir.join("2026-12-18-10.log.gz").exists(),
            "numeric order, not lexical"
        );
        assert!(dir.join("2026-12-19-2.log.gz").exists());
        assert!(dir.join("latest.log").exists());
        assert!(dir.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_rolls_when_the_date_changes() {
        let dir = tempdir("writer");
        // The writer compares against the real today on every write, so the first day is
        // the real today; the roll is then driven to a fixed later date.
        let day_one = today();
        let mut writer = RollingWriter::new(&dir, &day_one).unwrap();
        writer.write_all(b"day one\n").unwrap();
        writer.roll_if_date_changed(&day_one).unwrap();
        assert!(
            !dir.join(format!("{day_one}-1.log.gz")).exists(),
            "same day: no roll"
        );
        writer.roll_if_date_changed("2099-01-01").unwrap();
        assert_eq!(gunzip(&dir.join("2099-01-01-1.log.gz")), "day one\n");
        writer.write_all(b"day two\n").unwrap();
        writer.flush().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("latest.log")).unwrap(),
            "day two\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
