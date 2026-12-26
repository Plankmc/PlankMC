//! The server watchdog (vanilla's `ServerWatchdog`): when the next scheduled tick is more
//! than `max-tick-time` overdue, the tick is considered hung, the two fatal lines are
//! logged, and the halt handler runs (the process exits by default, as vanilla halts).
//! Paper's own watchdog thread watches a different setting (`spigot.yml` timeout, which
//! Plank does not read), so the vanilla mechanism keyed on `max-tick-time` is the one
//! implemented here. No crash report file is written.
//!
//! Before that, after ten seconds without a finished tick and every ten seconds from then
//! on, one line says so, as Paper's watchdog does. It is silent while the server is frozen
//! and before the first tick.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tracing::{Dispatch, error};

/// How long no tick finishes before a line says so, and how long until it says so again.
const SILENCE_REPORTED: Duration = Duration::from_secs(10);

/// The longest a line may take before the watchdog goes on: a console that takes nothing
/// must not keep the process from ending.
const REPORT_LIMIT: Duration = Duration::from_secs(2);

/// Whether a tick scheduled at `next_tick_millis` is hung at `now_millis`.
fn overdue(next_tick_millis: u64, now_millis: u64, max_millis: u64) -> bool {
    now_millis > next_tick_millis.saturating_add(max_millis)
}

/// Shared watchdog state: the next scheduled tick and the tick period, in millis since
/// the game loop started.
pub(crate) struct Watchdog {
    next_tick_millis: AtomicU64,
    period_millis: AtomicU64,
    /// When the last tick was published, which is when the one before it finished.
    finished_millis: AtomicU64,
    /// The publications so far; the first comes before any tick.
    published: AtomicU64,
    frozen: AtomicBool,
    silence_reported: Duration,
    running: Arc<AtomicBool>,
    origin: Instant,
}

/// The thread handle; dropping it (the game loop ending) stops the watchdog thread.
pub(crate) struct WatchdogHandle {
    running: Arc<AtomicBool>,
    // The thread handle itself: dropping the handle signals stop through `running`, and
    // the thread ends when it observes the flag; nobody joins it.
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl WatchdogHandle {
    /// Stops watching (the loop is shutting down; vanilla's thread ends with the server).
    pub(crate) fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

impl Drop for WatchdogHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Watchdog {
    pub(crate) fn new(origin: Instant) -> Arc<Self> {
        Self::reporting_after(origin, SILENCE_REPORTED)
    }

    fn reporting_after(origin: Instant, silence_reported: Duration) -> Arc<Self> {
        Arc::new(Self {
            next_tick_millis: AtomicU64::new(0),
            period_millis: AtomicU64::new(50),
            finished_millis: AtomicU64::new(0),
            published: AtomicU64::new(0),
            frozen: AtomicBool::new(false),
            silence_reported,
            running: Arc::new(AtomicBool::new(true)),
            origin,
        })
    }

    fn millis_at(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.origin).as_millis()).unwrap_or(u64::MAX)
    }

    /// Publishes the next scheduled tick, the current tick period and whether the server is
    /// frozen.
    pub(crate) fn publish(&self, at: Instant, period: Duration, frozen: bool) {
        self.finished_millis
            .store(self.millis_at(Instant::now()), Ordering::SeqCst);
        self.frozen.store(frozen, Ordering::SeqCst);
        self.published.fetch_add(1, Ordering::SeqCst);
        self.next_tick_millis
            .store(self.millis_at(at), Ordering::SeqCst);
        self.period_millis.store(
            u64::try_from(period.as_millis()).unwrap_or(50),
            Ordering::SeqCst,
        );
    }

    /// Starts the watchdog thread when `max_millis` is positive; `halt` runs when a tick
    /// is declared hung (the default handler exits the process, installed by the loop).
    /// A non-positive maximum disables the watchdog, as vanilla only starts it then.
    pub(crate) fn spawn(
        self: &Arc<Self>,
        max_millis: i64,
        halt: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<WatchdogHandle> {
        if max_millis <= 0 {
            return None;
        }
        let max = u64::try_from(max_millis).ok()?;
        let watchdog = Arc::clone(self);
        let running = Arc::clone(&self.running);
        let every = u64::try_from(self.silence_reported.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let log = tracing::dispatcher::get_default(Clone::clone);
        let thread = std::thread::Builder::new()
            .name("Server Watchdog".to_owned())
            .spawn(move || {
                // The publication the lines so far were about, and how many there were.
                let mut reported = (0, 0);
                while watchdog.running.load(Ordering::SeqCst) {
                    let now_millis =
                        u64::try_from(watchdog.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let next = watchdog.next_tick_millis.load(Ordering::SeqCst);
                    if overdue(next, now_millis, max) {
                        let took = Duration::from_millis(now_millis - next).as_secs_f64();
                        let period =
                            Duration::from_millis(watchdog.period_millis.load(Ordering::SeqCst))
                                .as_secs_f64();
                        report(&log, move || {
                            error!(
                                "A single server tick took {took:.2} seconds (should be max \
                                 {period:.2})"
                            );
                            error!("Considering it to be crashed, server will forcibly shutdown.");
                        });
                        halt();
                        return;
                    }
                    let mut until = next.saturating_add(max).saturating_sub(now_millis);
                    let finished = watchdog.finished_millis.load(Ordering::SeqCst);
                    if reported.0 != finished {
                        reported = (finished, 0);
                    }
                    if watchdog.published.load(Ordering::SeqCst) > 1
                        && !watchdog.frozen.load(Ordering::SeqCst)
                    {
                        let silent = now_millis.saturating_sub(finished);
                        if silent / every > reported.1 {
                            reported.1 = silent / every;
                            let seconds = silent / 1000;
                            report(&log, move || {
                                error!("The server has not responded for {seconds} seconds");
                            });
                        }
                        let next_line = every.saturating_mul(reported.1 + 1);
                        until = until.min(next_line.saturating_sub(silent));
                    }
                    let sleep = Duration::from_millis(until.clamp(10, 1000));
                    std::thread::sleep(sleep);
                }
            })
            .ok()?;
        Some(WatchdogHandle {
            running,
            _thread: Some(thread),
        })
    }
}

/// Runs `say` on a thread of its own and waits for it, within [`REPORT_LIMIT`].
fn report(log: &Dispatch, say: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().name("Server Watchdog report".to_owned());
    report_on(thread, log, say);
}

/// [`report`] with the thread to make. When it cannot be started, the line is written here.
fn report_on(thread: std::thread::Builder, log: &Dispatch, say: impl FnOnce() + Send + 'static) {
    let (hand_over, handed) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let (done, said) = std::sync::mpsc::channel();
    let dispatch = log.clone();
    let spawned = thread.spawn(move || {
        if let Ok(say) = handed.recv() {
            tracing::dispatcher::with_default(&dispatch, say);
            let _ = done.send(());
        }
    });
    if spawned.is_err() {
        tracing::dispatcher::with_default(log, say);
    } else if hand_over.send(Box::new(say)).is_ok() {
        let _ = said.recv_timeout(REPORT_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn overdue_only_past_the_maximum() {
        assert!(!overdue(1000, 1000, 60_000));
        assert!(!overdue(1000, 61_000, 60_000));
        assert!(overdue(1000, 61_001, 60_000));
        assert!(overdue(0, u64::MAX, 60_000));
    }

    #[test]
    fn a_hung_tick_fires_the_halt() {
        let watchdog = Watchdog::new(Instant::now());
        // The next tick stays at the origin: with a 50 ms maximum it is overdue at once.
        watchdog.next_tick_millis.store(0, Ordering::SeqCst);
        let halted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&halted);
        let handle = watchdog
            .spawn(50, Arc::new(move || flag.store(true, Ordering::SeqCst)))
            .expect("watchdog enabled");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !halted.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(halted.load(Ordering::SeqCst), "the halt ran");
        drop(handle);
    }

    #[test]
    fn a_disabled_watchdog_never_fires() {
        let watchdog = Watchdog::new(Instant::now());
        let halted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&halted);
        assert!(
            watchdog
                .spawn(0, Arc::new(move || flag.store(true, Ordering::SeqCst)))
                .is_none(),
            "max-tick-time=0 starts no thread"
        );
        let flag = Arc::clone(&halted);
        assert!(
            watchdog
                .spawn(-1, Arc::new(move || flag.store(true, Ordering::SeqCst)))
                .is_none()
        );
        std::thread::sleep(Duration::from_millis(150));
        assert!(!halted.load(Ordering::SeqCst));
    }

    #[test]
    fn stopping_the_watchdog_prevents_the_halt() {
        let watchdog = Watchdog::new(Instant::now());
        watchdog.next_tick_millis.store(u64::MAX, Ordering::SeqCst);
        let halted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&halted);
        let handle = watchdog
            .spawn(50, Arc::new(move || flag.store(true, Ordering::SeqCst)))
            .expect("watchdog enabled");
        drop(handle);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!halted.load(Ordering::SeqCst));
    }

    /// The log as text.
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Log {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A watchdog that reports silence after 100 ms, with a kill far off, and its log.
    /// `publications` come 1 ms apart before it is left alone.
    fn watched(publications: u32, frozen: bool) -> (Log, WatchdogHandle) {
        let log = Log::default();
        let into = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || into.clone())
            .finish();
        let watchdog = Watchdog::reporting_after(Instant::now(), Duration::from_millis(100));
        for _ in 0..publications {
            let next = Instant::now() + Duration::from_millis(50);
            watchdog.publish(next, Duration::from_millis(50), frozen);
            std::thread::sleep(Duration::from_millis(1));
        }
        let handle = crate::game::tests::with_subscriber(subscriber, || {
            watchdog
                .spawn(600_000, Arc::new(|| {}))
                .expect("watchdog enabled")
        });
        (log, handle)
    }

    fn lines(log: &Log) -> usize {
        log.text()
            .matches("The server has not responded for")
            .count()
    }

    #[test]
    fn a_tick_that_does_not_finish_is_said_again_and_again() {
        let (log, handle) = watched(2, false);
        let start = Instant::now();
        while lines(&log) < 3 && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(handle);
        assert!(lines(&log) >= 3, "{}", log.text());
        // One line for each period of silence, not one for each look.
        let most = start.elapsed().as_millis() / 100 + 1;
        assert!((lines(&log) as u128) <= most, "{}", log.text());
    }

    #[test]
    fn a_frozen_starting_or_stopped_server_is_not_said_to_hang() {
        let frozen = watched(2, true);
        let starting = watched(1, false);
        let stopped = watched(2, false);
        stopped.1.stop();
        std::thread::sleep(Duration::from_millis(400));
        for (log, _handle) in [&frozen, &starting] {
            assert_eq!(lines(log), 0, "{}", log.text());
        }
        // The stop can come after one line at most: the thread was already looking.
        assert!(lines(&stopped.0) <= 1, "{}", stopped.0.text());
    }

    #[test]
    fn a_line_is_written_when_no_thread_can_be_started_for_it() {
        let log = Log::default();
        let into = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || into.clone())
            .finish();
        crate::game::tests::with_subscriber(subscriber, || {
            let dispatch = tracing::dispatcher::get_default(Clone::clone);
            // No system has this much address space for one stack.
            let thread = std::thread::Builder::new().stack_size(1 << 60);
            report_on(thread, &dispatch, || error!("still said"));
        });
        assert!(log.text().contains("still said"), "{}", log.text());
    }
}
