//! Turning a burst of events into one rebuild.
//!
//! A save that arrives as an editor temp file, a write and a rename must cost
//! one rebuild, not three: every event restarts a trailing timer
//! ([`DEBOUNCE`]), and a stream that never pauses still rebuilds every
//! [`MAX_WAIT`], so a script rewriting the folder is never starved.
//!
//! Pure: the clock is passed in, so the unit tests drive every scenario with
//! an `Instant` they choose.

use std::time::{Duration, Instant};

/// How long after the last event the rebuild fires.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// How long a continuous event stream may delay a rebuild.
pub const MAX_WAIT: Duration = Duration::from_secs(2);

/// The trailing-edge debouncer of the watch loop.
#[derive(Debug, Default)]
pub struct Debouncer {
    /// Whether at least one unexpired event has been seen.
    pending: bool,
    /// The first event of the current burst; pins the maximum wait.
    first: Option<Instant>,
    /// The last event seen; restarts the trailing timer.
    last: Option<Instant>,
}

impl Debouncer {
    /// A debouncer with no pending events.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one event seen at `now`; restarts the trailing timer.
    pub fn on_event(&mut self, now: Instant) {
        self.pending = true;
        if self.first.is_none() {
            self.first = Some(now);
        }
        self.last = Some(now);
    }

    /// When the burst fires, or `None` while nothing is pending.
    ///
    /// The earlier of "a quiet [`DEBOUNCE`] after the last event" and
    /// "[`MAX_WAIT`] after the first event of the burst".
    pub fn deadline(&self) -> Option<Instant> {
        let first = self.first?;
        let last = self.last?;
        Some((first + MAX_WAIT).min(last + DEBOUNCE))
    }

    /// Whether the deadline has been reached at `now`.
    ///
    /// A reached deadline fires once and resets the state, so the next event
    /// starts a fresh burst.
    pub fn poll(&mut self, now: Instant) -> bool {
        match self.deadline() {
            Some(deadline) if now >= deadline => {
                *self = Self::new();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn one_event_fires_once_after_the_debounce() {
        let mut debouncer = Debouncer::new();
        let t0 = at(0);
        debouncer.on_event(t0);

        assert!(!debouncer.poll(t0 + Duration::from_millis(149)));
        assert!(debouncer.poll(t0 + Duration::from_millis(150)));
        // The fire consumed the burst.
        assert!(!debouncer.poll(t0 + Duration::from_millis(151)));
        assert_eq!(debouncer.deadline(), None);
    }

    #[test]
    fn a_burst_fires_once_at_the_last_event_plus_the_debounce() {
        let mut debouncer = Debouncer::new();
        let t0 = at(0);
        debouncer.on_event(t0);
        debouncer.on_event(t0 + Duration::from_millis(50));
        debouncer.on_event(t0 + Duration::from_millis(100));

        assert!(!debouncer.poll(t0 + Duration::from_millis(249)));
        assert!(debouncer.poll(t0 + Duration::from_millis(250)));
        assert!(!debouncer.poll(t0 + Duration::from_millis(260)));
    }

    #[test]
    fn a_continuous_stream_fires_every_max_wait() {
        let mut debouncer = Debouncer::new();
        let t0 = at(0);
        debouncer.on_event(t0);

        // Events keep arriving every 100 ms; each restarts the trailing timer
        // but never pushes past the first event plus MAX_WAIT.
        let mut fired_at = None;
        for ms in (100..=2100).step_by(100) {
            let now = t0 + Duration::from_millis(ms);
            debouncer.on_event(now);
            if debouncer.poll(now) && fired_at.is_none() {
                fired_at = Some(ms);
            }
        }
        assert_eq!(fired_at, Some(2000), "the burst must fire at MAX_WAIT");

        // The next burst is pinned from its first event (2100), not from the
        // first event ever seen: a stream still rebuilds every MAX_WAIT.
        let mut next = None;
        for ms in (2100..=4200).step_by(100) {
            let now = t0 + Duration::from_millis(ms);
            debouncer.on_event(now);
            if debouncer.poll(now) && next.is_none() {
                next = Some(ms);
            }
        }
        assert_eq!(next, Some(4100));
    }

    #[test]
    fn nothing_fires_without_an_event() {
        let mut debouncer = Debouncer::new();
        let t0 = at(0);
        for ms in [100, 500, 1000, 5000] {
            assert!(!debouncer.poll(t0 + Duration::from_millis(ms)));
        }
    }

    #[test]
    fn the_state_resets_after_a_fire() {
        let mut debouncer = Debouncer::new();
        let t0 = at(0);
        debouncer.on_event(t0);
        assert!(debouncer.poll(t0 + Duration::from_millis(150)));

        debouncer.on_event(t0 + Duration::from_millis(300));
        // A fresh burst: the deadline is measured from the new event, not
        // left over from the fired one.
        assert!(!debouncer.poll(t0 + Duration::from_millis(350)));
        assert!(debouncer.poll(t0 + Duration::from_millis(450)));
    }
}
