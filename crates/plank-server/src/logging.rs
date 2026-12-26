//! Paper-style console and file logging: `[HH:MM:SS INFO]: message`.
//!
//! The file follows Paper's log4j setup: `logs/latest.log` rolls into
//! `logs/yyyy-MM-dd-N.log.gz` at every start and every day change, keeping at most 1000
//! rolled files. Line timestamps stay time-only, as in Paper's patterns; the date of a
//! rolled file is its file name.
//!
//! A panic of any thread is also written to `latest.log`, with the thread, the place and the
//! call stack; the terminal keeps the text of the standard panic handler.

use std::backtrace::Backtrace;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use plank_types::log_text;
use time::OffsetDateTime;
use time::macros::format_description;
use tracing::{Event, Level, Metadata, Subscriber, error, warn};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{FilterFn, LevelFilter, filter_fn};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

/// The most rolled logs kept (Paper's rollover strategy maximum).
const MAX_ROLLED_LOGS: usize = 1000;

/// The log target of the panic entry, which the console leaves to the standard handler.
const PANIC_TARGET: &str = "plank_server::panic";

/// How often the panics of one place are written out in full.
const PANIC_REPEAT: Duration = Duration::from_secs(60);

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
    roll_latest_into(dir, date, |dest| std::fs::File::create(dest))
}

/// [`roll_latest`] with the way to make the archive's file.
fn roll_latest_into(
    dir: &Path,
    date: &str,
    create: impl FnOnce(&Path) -> io::Result<std::fs::File>,
) -> io::Result<Option<PathBuf>> {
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
    let output = create(&dest)?;
    let archive = || {
        let mut encoder = flate2::write::GzEncoder::new(output, flate2::Compression::default());
        io::copy(&mut input, &mut encoder)?;
        encoder.finish()?;
        std::fs::remove_file(&latest)
    };
    match archive() {
        Ok(()) => Ok(Some(dest)),
        Err(e) => {
            // The plain file is still whole, and half an archive helps nobody.
            let _ = std::fs::remove_file(&dest);
            Err(e)
        }
    }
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
    today: Box<dyn Fn() -> String + Send>,
}

impl RollingWriter {
    /// Writes to the end of `latest.log`, which [`open`] has archived away unless that
    /// failed.
    fn new(dir: &Path, today: impl Fn() -> String + Send + 'static) -> io::Result<Self> {
        Ok(Self {
            dir: dir.to_path_buf(),
            date: today(),
            file: Some(append_to_latest(dir)?),
            today: Box::new(today),
        })
    }

    /// Rolls the file on a new day, into an archive dated with the day that ended, as
    /// Paper's. A roll that fails is said once and tried again at the
    /// next day change; until then the lines go on into the same file.
    fn roll_if_date_changed(&mut self) {
        let today = (self.today)();
        if today == self.date {
            return;
        }
        let ended = std::mem::replace(&mut self.date, today);
        self.file = None;
        match roll_latest(&self.dir, &ended) {
            Ok(_) => {
                let _ = prune_rolled(&self.dir, MAX_ROLLED_LOGS);
            }
            Err(e) => warn!(
                "Could not roll logs/latest.log, going on in the same file until the next \
                 day: {e}"
            ),
        }
    }
}

fn append_to_latest(dir: &Path) -> io::Result<std::fs::File> {
    std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("latest.log"))
}

impl Write for RollingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.roll_if_date_changed();
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(append_to_latest(&self.dir)?),
        };
        file.write(buf)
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

/// Keeps the log file's writer; dropping it writes out the queued lines.
pub struct LogGuard(Arc<Mutex<Option<WorkerGuard>>>);

impl LogGuard {
    /// What dropping the guard does, for an exit that drops nothing: the queued lines are
    /// written to the file, within about a second.
    pub fn closer(&self) -> impl Fn() + Send + Sync + 'static {
        let writer = Arc::clone(&self.0);
        move || {
            // Taken first: a write that hangs holds no lock.
            let taken = writer.lock().unwrap_or_else(PoisonError::into_inner).take();
            drop(taken);
        }
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        self.closer()();
    }
}

/// Installs console logging plus `logs/latest.log` under `dir`, and the log entry of
/// panics. Returns a guard that must be kept alive for the file writer to flush.
pub fn init(dir: &Path) -> io::Result<LogGuard> {
    let level = std::env::var_os("PLANK_LOG");
    let (log, guard, problems) = open(dir, level.as_deref(), crate::console::LogOutput)?;
    log.init();
    report(&problems);
    log_panics();
    Ok(guard)
}

/// The log of [`init`], not yet installed, and what went wrong in opening it.
fn open<W>(
    dir: &Path,
    level: Option<&OsStr>,
    console: W,
) -> io::Result<(
    impl Subscriber + Send + Sync + use<W>,
    LogGuard,
    Vec<String>,
)>
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs)?;
    let mut problems = Vec::new();
    // Paper's startup roll: the previous run's latest.log becomes the next dated gz,
    // instead of replacing an older one.
    if let Err(e) = roll_latest(&logs, &today()) {
        problems.push(format!(
            "Could not archive the last run's logs/latest.log, going on in the same file: {e}"
        ));
    }
    let _ = prune_rolled(&logs, MAX_ROLLED_LOGS);
    let (file, guard) = tracing_appender::non_blocking(RollingWriter::new(&logs, today)?);

    let (filter, unread) = filter_from(level);
    if let Some(value) = unread {
        problems.push(format!(
            "PLANK_LOG cannot be read: \"{}\"; using \"info\"",
            log_text(&value)
        ));
    }
    // The file comes first: a console that takes nothing keeps no line out of it.
    let log = tracing_subscriber::registry()
        .with(filter)
        .with(without_editor_chatter())
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(PaperFormat)
                .with_ansi(false)
                .with_writer(file),
        )
        .with(
            console_layer(console)
                .with_filter(filter_fn(|metadata| metadata.target() != PANIC_TARGET)),
        );
    Ok((log, LogGuard(Arc::new(Mutex::new(Some(guard)))), problems))
}

fn report(problems: &[String]) {
    for problem in problems {
        warn!("{problem}");
    }
}

/// The filter that `PLANK_LOG` asks for, and the value when it cannot be read. Without a
/// readable value the log is at `info`. No value keeps the entry of a panic out of the log.
fn filter_from(value: Option<&OsStr>) -> (EnvFilter, Option<String>) {
    let Some(value) = value else {
        return (EnvFilter::new("info"), None);
    };
    let read = value
        .to_str()
        .filter(|text| !is_unknown_word(text))
        .and_then(|text| EnvFilter::try_new(text).ok())
        .map(|filter| match format!("{PANIC_TARGET}=error").parse() {
            Ok(panics) => filter.add_directive(panics),
            Err(_) => filter,
        });
    match read {
        Some(filter) => (filter, None),
        None => (
            EnvFilter::new("info"),
            Some(value.to_string_lossy().into_owned()),
        ),
    }
}

/// A single word that is neither a level nor a part of the server, such as `verbose`. The
/// filter would take it for the name of a module and silence everything else.
fn is_unknown_word(text: &str) -> bool {
    !text.contains(['=', ',', ':', '[', '_'])
        && text.parse::<LevelFilter>().is_err()
        && !["plank", "rustyline", "tokio"].contains(&text)
}

/// The places that panicked lately.
#[derive(Default)]
struct PanicPlaces(Mutex<HashMap<String, (Instant, u64)>>);

impl PanicPlaces {
    /// Whether a panic at `place` is written out now: the first one, and then one a minute.
    /// The answer holds how many were left out since the last.
    fn due(&self, place: &str, now: Instant) -> Option<u64> {
        let mut places = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match places.get_mut(place) {
            Some((written, left_out)) if now.duration_since(*written) < PANIC_REPEAT => {
                *left_out += 1;
                None
            }
            Some((written, left_out)) => {
                *written = now;
                Some(std::mem::take(left_out))
            }
            None => {
                places.insert(place.to_owned(), (now, 0));
                Some(0)
            }
        }
    }
}

/// Adds the log entry to the panic handler in place, which keeps printing to the terminal.
fn log_panics() {
    let places = PanicPlaces::default();
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        log_panic(&places, info);
    }));
}

/// One entry: the thread, the place, the panic's text and the call stack. It runs in the
/// panicking thread, so it takes no lock the thread could hold: the console is left out and
/// the file writer only takes a message.
fn log_panic(places: &PanicPlaces, info: &PanicHookInfo<'_>) {
    let place = info
        .location()
        .map_or_else(|| "an unknown place".to_owned(), ToString::to_string);
    let Some(left_out) = places.due(&place, Instant::now()) else {
        return;
    };
    let payload = info.payload();
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic");
    let again = match left_out {
        0 => String::new(),
        n => format!(" ({n} more panics here were not written out)"),
    };
    error!(
        target: PANIC_TARGET,
        "Thread \"{}\" panicked at {place}: {}{again}\nStack backtrace:\n{}",
        std::thread::current().name().unwrap_or("<unnamed>"),
        log_text(text),
        Backtrace::force_capture()
    );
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

    /// A clock the test turns, and the writer that reads it.
    fn writer_with_a_clock(dir: &Path, day: &str) -> (RollingWriter, Arc<Mutex<String>>) {
        let clock = Arc::new(Mutex::new(day.to_owned()));
        let read = Arc::clone(&clock);
        let writer = RollingWriter::new(dir, move || read.lock().unwrap().clone()).unwrap();
        (writer, clock)
    }

    fn turn(clock: &Mutex<String>, day: &str) {
        day.clone_into(&mut clock.lock().unwrap());
    }

    #[test]
    fn writer_rolls_when_the_date_changes() {
        let dir = tempdir("writer");
        let (mut writer, clock) = writer_with_a_clock(&dir, "2099-01-01");
        writer.write_all(b"day one\n").unwrap();
        assert!(
            !dir.join("2099-01-01-1.log.gz").exists(),
            "same day: no roll"
        );
        // Midnight: the next line starts a new file.
        turn(&clock, "2099-01-02");
        writer.write_all(b"day two\n").unwrap();
        writer.flush().unwrap();
        // The archive has the date of the day that ended.
        assert_eq!(gunzip(&dir.join("2099-01-01-1.log.gz")), "day one\n");
        assert_eq!(
            std::fs::read_to_string(dir.join("latest.log")).unwrap(),
            "day two\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A console that keeps what it is shown.
    #[derive(Clone, Default)]
    struct Shown(Arc<Mutex<Vec<u8>>>);

    impl Shown {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Shown {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'w> MakeWriter<'w> for Shown {
        type Writer = Shown;

        fn make_writer(&'w self) -> Shown {
            self.clone()
        }
    }

    /// Opens the log in `dir`, runs `body` under it and returns what the console and then
    /// `latest.log` hold.
    fn logged(dir: &Path, level: Option<&str>, body: impl FnOnce()) -> (String, String) {
        let shown = Shown::default();
        let (log, guard, problems) =
            open(dir, level.map(OsStr::new), shown.clone()).expect("the log opens");
        tracing::subscriber::with_default(log, || {
            report(&problems);
            body();
        });
        // The closer is what an exit that drops nothing calls.
        guard.closer()();
        let file = std::fs::read_to_string(dir.join("logs").join("latest.log")).unwrap();
        (shown.text(), file)
    }

    #[test]
    fn a_start_with_nothing_wrong_says_nothing() {
        let dir = tempdir("silent");
        for level in [
            None,
            Some("info"),
            Some("plank_app=debug,info"),
            Some("WARN"),
        ] {
            let (console, file) = logged(&dir, level, || {});
            assert_eq!((console.as_str(), file.as_str()), ("", ""), "{level:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_level_that_cannot_be_read_is_said_once() {
        for level in ["verbose", "plank=verbose"] {
            let dir = tempdir("level");
            let (console, file) = logged(&dir, Some(level), || tracing::info!("goes on"));
            let warning = format!("WARN]: PLANK_LOG cannot be read: \"{level}\"; using \"info\"");
            assert_eq!(file.matches(&warning).count(), 1, "{file}");
            assert!(file.contains("goes on"), "{file}");
            assert_eq!(console, file);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The disk is full: the archive is begun and cannot be written.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_roll_that_fails_half_way_leaves_no_archive_and_the_whole_log() {
        let dir = tempdir("half");
        std::fs::write(dir.join("latest.log"), "the lines\n").unwrap();
        let failed = roll_latest_into(&dir, "2099-01-01", |dest| {
            std::fs::write(dest, "half")?;
            std::fs::File::options().write(true).open("/dev/full")
        });
        assert!(failed.is_err(), "{failed:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("latest.log")).unwrap(),
            "the lines\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Makes the archive of `date` impossible to create: its name is a link into a folder
    /// that does not exist.
    #[cfg(unix)]
    fn block_the_archive(logs: &Path, date: &str) {
        let archive = logs.join(format!("{date}-1.log.gz"));
        std::os::unix::fs::symlink(logs.join("no such folder/file"), archive).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_midnight_roll_keeps_every_line_and_warns_once() {
        let dir = tempdir("full");
        let (mut writer, clock) = writer_with_a_clock(&dir, "2099-01-01");
        block_the_archive(&dir, "2099-01-01");
        let shown = Shown::default();
        let log = tracing_subscriber::registry().with(console_layer(shown.clone()));
        tracing::subscriber::with_default(log, || {
            writer.write_all(b"before\n").unwrap();
            turn(&clock, "2099-01-02");
            writer.write_all(b"first\n").unwrap();
            writer.write_all(b"second\n").unwrap();
        });
        assert_eq!(
            std::fs::read_to_string(dir.join("latest.log")).unwrap(),
            "before\nfirst\nsecond\n"
        );
        let shown = shown.text();
        assert_eq!(shown.matches("Could not roll").count(), 1, "{shown}");
        // The next midnight tries again.
        turn(&clock, "2099-01-03");
        writer.write_all(b"third\n").unwrap();
        assert_eq!(
            gunzip(&dir.join("2099-01-02-1.log.gz")),
            "before\nfirst\nsecond\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_log_that_cannot_be_archived_at_the_start_is_not_emptied() {
        let dir = tempdir("kept");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("latest.log"), "the last run\n").unwrap();
        block_the_archive(&logs, &today());
        let (_, file) = logged(&dir, None, || {});
        assert!(file.starts_with("the last run\n"), "{file}");
        assert!(
            file.contains("WARN]: Could not archive the last run's"),
            "{file}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panic_is_written_to_the_file_with_its_place_and_stack() {
        let dir = tempdir("panic");
        log_panics();
        let (console, file) = logged(&dir, None, || {
            for _ in 0..3 {
                let caught = std::panic::catch_unwind(|| panic!("on\npurpose"));
                assert!(caught.is_err());
            }
        });
        let _ = std::panic::take_hook();
        assert_eq!(console, "", "the terminal has the standard handler's text");
        assert_eq!(file.matches("panicked at").count(), 1, "{file}");
        assert!(file.contains(" ERROR]: Thread \""), "{file}");
        assert!(file.contains("logging.rs:"), "{file}");
        assert!(file.contains(": on purpose\nStack backtrace:\n"), "{file}");
        // A frame of the test itself, with the line it was at.
        let frames = file.split_once("Stack backtrace:").unwrap().1;
        assert!(frames.contains("logging.rs:"), "{frames}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panic_reaches_the_file_when_the_log_level_leaves_it_out() {
        log_panics();
        for level in ["off", "plank_app=debug"] {
            let dir = tempdir("panic-off");
            let (console, file) = logged(&dir, Some(level), || {
                tracing::error!("left out");
                // A place for each level, so that neither is held back as a repeat.
                let caught = if level == "off" {
                    std::panic::catch_unwind(|| panic!("with off"))
                } else {
                    std::panic::catch_unwind(|| panic!("with one module"))
                };
                assert!(caught.is_err());
            });
            assert_eq!(console, "", "{level}");
            assert_eq!(file.matches("panicked at").count(), 1, "{level}: {file}");
            assert!(!file.contains("left out"), "{level}: {file}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = std::panic::take_hook();
    }

    #[test]
    fn a_place_that_panics_again_is_written_once_a_minute() {
        let places = PanicPlaces::default();
        let start = Instant::now();
        assert_eq!(places.due("a.rs:1:1", start), Some(0));
        assert_eq!(places.due("a.rs:1:1", start), None);
        assert_eq!(places.due("b.rs:1:1", start), Some(0));
        assert_eq!(places.due("a.rs:1:1", start + PANIC_REPEAT / 2), None);
        assert_eq!(places.due("a.rs:1:1", start + PANIC_REPEAT), Some(2));
        assert_eq!(places.due("a.rs:1:1", start + PANIC_REPEAT * 3 / 2), None);
    }
}
