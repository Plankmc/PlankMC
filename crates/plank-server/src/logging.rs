//! Paper-style console and file logging: `[HH:MM:SS INFO]: message`.

use std::fmt;
use std::path::Path;

use time::OffsetDateTime;
use time::macros::format_description;
use tracing::{Event, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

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
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let clock = now
            .format(format_description!("[hour]:[minute]:[second]"))
            .unwrap_or_default();
        write!(writer, "[{clock} {}]: ", event.metadata().level())?;
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// Installs console logging plus `logs/latest.log` under `dir`. Returns a guard that must be
/// kept alive for the file writer to flush.
pub fn init(dir: &Path) -> std::io::Result<tracing_appender::non_blocking::WorkerGuard> {
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs)?;
    let latest = logs.join("latest.log");
    if latest.exists() {
        let _ = std::fs::rename(&latest, logs.join("previous.log"));
    }
    let (file, guard) =
        tracing_appender::non_blocking(tracing_appender::rolling::never(&logs, "latest.log"));

    let filter = EnvFilter::try_from_env("PLANK_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().event_format(PaperFormat))
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(PaperFormat)
                .with_ansi(false)
                .with_writer(file),
        )
        .init();
    Ok(guard)
}
