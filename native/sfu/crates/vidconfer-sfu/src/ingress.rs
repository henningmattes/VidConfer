//! Per-session cap on incoming media. Counts every datagram a session's `Rtc` accepts in
//! one-second windows. Above the cap the session's video frames are dropped (audio passes);
//! if it stays above the cap for longer than `GRACE` the session is closed (`ingress-limit`).

use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(1);
pub const GRACE: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct IngressLimiter {
    /// Allowed bytes per window.
    cap: u64,
    window_start: Instant,
    window_bytes: u64,
    limited: bool,
    over_since: Option<Instant>,
}

impl IngressLimiter {
    pub fn new(max_kbps: u64, now: Instant) -> Self {
        IngressLimiter {
            cap: max_kbps.saturating_mul(1000) / 8,
            window_start: now,
            window_bytes: 0,
            limited: false,
            over_since: None,
        }
    }

    /// Closes the current window if it is over and updates the state.
    pub fn tick(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.window_start);
        if elapsed < WINDOW {
            return;
        }
        // Bytes per second over the window (it can be longer than a second when idle).
        let rate = (self.window_bytes as f64 / elapsed.as_secs_f64()) as u64;
        if rate > self.cap {
            self.limited = true;
            self.over_since.get_or_insert(self.window_start);
        } else {
            self.limited = false;
            self.over_since = None;
        }
        self.window_start = now;
        self.window_bytes = 0;
    }

    /// Records `bytes` received now.
    pub fn record(&mut self, bytes: usize, now: Instant) {
        self.tick(now);
        self.window_bytes += bytes as u64;
        if self.window_bytes > self.cap && !self.limited {
            // Over the cap already within this window: start dropping right away.
            self.limited = true;
            self.over_since.get_or_insert(self.window_start);
        }
    }

    /// Video of this session is dropped.
    pub fn limited(&self) -> bool {
        self.limited
    }

    /// The session has been over the cap for longer than `GRACE`.
    pub fn exceeded(&self, now: Instant) -> bool {
        self.over_since
            .is_some_and(|t| now.saturating_duration_since(t) > GRACE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Feeds `kbps` for `secs` seconds in 10 ms steps.
    fn feed(l: &mut IngressLimiter, t: &mut Instant, kbps: u64, secs: u64) {
        let per_step = (kbps * 1000 / 8 / 100) as usize;
        for _ in 0..secs * 100 {
            *t += 10 * MS;
            l.record(per_step, *t);
        }
    }

    #[test]
    fn under_the_cap_nothing_happens() {
        let mut t = Instant::now();
        let mut l = IngressLimiter::new(1000, t);
        feed(&mut l, &mut t, 900, 30);
        assert!(!l.limited());
        assert!(!l.exceeded(t));
    }

    #[test]
    fn short_burst_limits_then_recovers() {
        let mut t = Instant::now();
        let mut l = IngressLimiter::new(1000, t);
        feed(&mut l, &mut t, 3000, 3);
        assert!(l.limited());
        assert!(!l.exceeded(t));
        feed(&mut l, &mut t, 500, 2);
        assert!(!l.limited());
        assert!(!l.exceeded(t + Duration::from_secs(60)));
    }

    #[test]
    fn limits_within_the_first_window() {
        let t = Instant::now();
        let mut l = IngressLimiter::new(800, t); // 100_000 bytes per second
        l.record(60_000, t + 100 * MS);
        assert!(!l.limited());
        l.record(60_000, t + 200 * MS);
        assert!(l.limited());
    }

    #[test]
    fn sustained_excess_is_exceeded_after_grace() {
        let mut t = Instant::now();
        let start = t;
        let mut l = IngressLimiter::new(1000, t);
        feed(&mut l, &mut t, 2000, 9);
        assert!(l.limited());
        assert!(!l.exceeded(t));
        feed(&mut l, &mut t, 2000, 3);
        assert!(l.exceeded(t));
        assert!(t.duration_since(start) <= Duration::from_secs(12));
    }

    #[test]
    fn idle_session_is_not_limited() {
        let t = Instant::now();
        let mut l = IngressLimiter::new(1000, t);
        l.record(200_000, t + 10 * MS);
        assert!(l.limited());
        // Nothing arrives for 5 s; the periodic tick closes the window at a low rate.
        l.tick(t + Duration::from_secs(5));
        assert!(!l.limited());
        assert!(!l.exceeded(t + Duration::from_secs(20)));
    }
}
