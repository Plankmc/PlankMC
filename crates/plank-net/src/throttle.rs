//! Per-address login-attempt throttle (Paper's `settings.connection-throttle` semantics).
//!
//! Paper tracks the last login handshake time per remote address: a further login from the
//! same address inside the window is refused with the connection-throttle kick message, and
//! that attempt itself moves the window forward. Loopback addresses are exempt. A window of
//! zero disables the check. Vanilla has no such throttle.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How many accepted attempts may pass before stale entries are pruned (Paper cleans up
/// after every 200 counted attempts).
const PRUNE_EVERY: u64 = 200;

/// The last login attempt time per address, shared by every connection.
pub(crate) struct ConnectionThrottle {
    window: Duration,
    state: Mutex<ThrottleState>,
}

#[derive(Default)]
struct ThrottleState {
    entries: HashMap<IpAddr, Instant>,
    accepted: u64,
}

impl ConnectionThrottle {
    pub(crate) fn new(window: Duration) -> Self {
        Self {
            window,
            state: Mutex::new(ThrottleState::default()),
        }
    }

    /// Records a login attempt from `address` at `now`; `true` when the attempt is inside
    /// the window after the previous one (the caller refuses the login).
    pub(crate) fn check(&self, address: IpAddr, now: Instant) -> bool {
        if self.window.is_zero() || address.is_loopback() {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let throttled = state
            .entries
            .get(&address)
            .is_some_and(|last| now.saturating_duration_since(*last) < self.window);
        state.entries.insert(address, now);
        if throttled {
            return true;
        }
        state.accepted += 1;
        if state.accepted > PRUNE_EVERY {
            state.accepted = 0;
            let window = self.window;
            state
                .entries
                .retain(|_, last| now.saturating_duration_since(*last) <= window);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::time::{Duration, Instant};

    use super::ConnectionThrottle;

    fn addr(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn second_login_inside_the_window_is_throttled_and_extends_it() {
        let throttle = ConnectionThrottle::new(Duration::from_millis(4000));
        let remote = addr("203.0.113.7");
        let start = Instant::now();
        assert!(!throttle.check(remote, start));
        // Inside the window: throttled, and the attempt moves the window forward.
        assert!(throttle.check(remote, start + Duration::from_millis(3999)));
        assert!(throttle.check(remote, start + Duration::from_millis(7998)));
        // Only after a full quiet window does the next attempt pass.
        assert!(!throttle.check(remote, start + Duration::from_millis(11_998)));
    }

    #[test]
    fn addresses_are_tracked_independently() {
        let throttle = ConnectionThrottle::new(Duration::from_secs(4));
        let now = Instant::now();
        assert!(!throttle.check(addr("203.0.113.7"), now));
        assert!(!throttle.check(addr("198.51.100.9"), now));
        assert!(throttle.check(addr("203.0.113.7"), now));
    }

    #[test]
    fn loopback_addresses_are_never_throttled() {
        let throttle = ConnectionThrottle::new(Duration::from_secs(4));
        let now = Instant::now();
        for text in ["127.0.0.1", "::1"] {
            assert!(!throttle.check(addr(text), now), "{text}");
            assert!(!throttle.check(addr(text), now), "{text}");
        }
    }

    #[test]
    fn a_zero_window_disables_the_throttle() {
        let throttle = ConnectionThrottle::new(Duration::ZERO);
        let now = Instant::now();
        assert!(!throttle.check(addr("203.0.113.7"), now));
        assert!(!throttle.check(addr("203.0.113.7"), now));
    }

    #[test]
    fn stale_entries_are_pruned_after_many_attempts() {
        let throttle = ConnectionThrottle::new(Duration::from_secs(4));
        let start = Instant::now();
        assert!(!throttle.check(addr("203.0.113.7"), start));
        let later = start + Duration::from_secs(5);
        for i in 0..201u32 {
            let octets = [198, 51, 100, u8::try_from(i % 250 + 1).unwrap()];
            assert!(!throttle.check(IpAddr::from(octets), later));
        }
        let state = throttle.state.lock().unwrap();
        assert!(
            !state.entries.contains_key(&addr("203.0.113.7")),
            "the stale first address must be pruned"
        );
    }
}
