//! The response tracker of a command's feedback (vanilla `CommandResponseTracker`).
//!
//! A command that changes something on several targets counts the changes per target: the
//! total of the values, and how many targets there were and how many changed. The success
//! message says "single" when exactly one target changed, naming it, and "multiple" with the
//! count otherwise.

/// Counts the values a command changed for its targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseTracker<T> {
    /// Sum of the tracked values.
    total: i32,
    /// Number of tracked targets.
    all: usize,
    /// Number of targets with a non-zero value.
    non_zero: usize,
    /// The only tracked target, when there was exactly one.
    only: Option<T>,
    /// The only target with a non-zero value, when there was exactly one.
    only_non_zero: Option<T>,
}

impl<T: Clone> Default for ResponseTracker<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> ResponseTracker<T> {
    /// An empty tracker.
    pub fn new() -> Self {
        Self {
            total: 0,
            all: 0,
            non_zero: 0,
            only: None,
            only_non_zero: None,
        }
    }

    /// Tracks one target's value (any non-zero value counts as changed).
    pub fn track(&mut self, target: T, value: i32) {
        self.total += value;
        self.all += 1;
        self.only = (self.all == 1).then(|| target.clone());
        if value != 0 {
            self.non_zero += 1;
            self.only_non_zero = (self.non_zero == 1).then_some(target);
        }
    }

    /// Tracks whether something changed on `target`.
    pub fn track_changed(&mut self, target: T, changed: bool) {
        self.track(target, i32::from(changed));
    }

    /// The sum of the tracked values.
    pub fn total(&self) -> i32 {
        self.total
    }

    /// The number of tracked targets.
    pub fn count(&self) -> usize {
        self.all
    }

    /// The number of targets with a non-zero value.
    pub fn changed(&self) -> usize {
        self.non_zero
    }

    /// The only tracked target, if there was exactly one.
    pub fn only(&self) -> Option<&T> {
        self.only.as_ref()
    }

    /// The only target with a non-zero value, if there was exactly one.
    pub fn only_changed(&self) -> Option<&T> {
        self.only_non_zero.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_all_and_non_zero() {
        let mut tracker = ResponseTracker::new();
        assert_eq!(
            (tracker.total(), tracker.count(), tracker.changed()),
            (0, 0, 0)
        );
        assert_eq!(tracker.only(), None);
        tracker.track("a", 0);
        assert_eq!(
            (tracker.total(), tracker.count(), tracker.changed()),
            (0, 1, 0)
        );
        assert_eq!(tracker.only(), Some(&"a"));
        assert_eq!(tracker.only_changed(), None);
        tracker.track("b", 2);
        assert_eq!(
            (tracker.total(), tracker.count(), tracker.changed()),
            (2, 2, 1)
        );
        assert_eq!(tracker.only(), None);
        assert_eq!(tracker.only_changed(), Some(&"b"));
        tracker.track("c", 3);
        assert_eq!(
            (tracker.total(), tracker.count(), tracker.changed()),
            (5, 3, 2)
        );
        assert_eq!(tracker.only_changed(), None);
    }

    #[test]
    fn a_boolean_is_one_or_zero() {
        let mut tracker = ResponseTracker::new();
        tracker.track_changed("a", false);
        tracker.track_changed("b", true);
        assert_eq!((tracker.total(), tracker.changed()), (1, 1));
    }
}
