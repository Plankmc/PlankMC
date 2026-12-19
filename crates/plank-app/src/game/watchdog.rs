//! The server watchdog (vanilla's `ServerWatchdog`): when the next scheduled tick is more
//! than `max-tick-time` overdue, the tick is considered hung, the two fatal lines are
//! logged, and the halt handler runs (the process exits by default, as vanilla halts).
//! Paper's own watchdog thread watches a different setting (`spigot.yml` timeout, which
//! Plank does not read), so the vanilla mechanism keyed on `max-tick-time` is the one
//! implemented here. No crash report file is written.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tracing::error;

/// Whether a tick scheduled at `next_tick_millis` is hung at `now_millis`.
fn overdue(next_tick_millis: u64, now_millis: u64, max_millis: u64) -> bool {
    now_millis > next_tick_millis.saturating_add(max_millis)
}

/// Shared watchdog state: the next scheduled tick and the tick period, in millis since
/// the game loop started.
pub(crate) struct Watchdog {
    next_tick_millis: AtomicU64,
    period_millis: AtomicU64,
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
        Arc::new(Self {
            next_tick_millis: AtomicU64::new(0),
            period_millis: AtomicU64::new(50),
            running: Arc::new(AtomicBool::new(true)),
            origin,
        })
    }

    /// Publishes the next scheduled tick (and the current tick period).
    pub(crate) fn publish(&self, at: Instant, period: Duration) {
        self.next_tick_millis.store(
            u64::try_from(at.saturating_duration_since(self.origin).as_millis())
                .unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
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
        let thread = std::thread::Builder::new()
            .name("Server Watchdog".to_owned())
            .spawn(move || {
                while watchdog.running.load(Ordering::SeqCst) {
                    let now_millis = u64::try_from(watchdog.origin.elapsed().as_millis())
                        .unwrap_or(u64::MAX);
                    let next = watchdog.next_tick_millis.load(Ordering::SeqCst);
                    if overdue(next, now_millis, max) {
                        let took = Duration::from_millis(now_millis - next).as_secs_f64();
                        let period = Duration::from_millis(
                            watchdog.period_millis.load(Ordering::SeqCst),
                        )
                        .as_secs_f64();
                        error!(
                            "A single server tick took {took:.2} seconds (should be max {period:.2})"
                        );
                        error!("Considering it to be crashed, server will forcibly shutdown.");
                        halt();
                        return;
                    }
                    let until = next
                        .saturating_add(max)
                        .saturating_sub(now_millis);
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
}
