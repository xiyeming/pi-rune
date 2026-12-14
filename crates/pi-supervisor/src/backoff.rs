//! Restart policy for the pi child process.
//!
//! pi can exit for ordinary reasons (the user closes it, an extension calls `ctx.shutdown()`), for
//! bad reasons (a crash), or because `spawn` never worked at all. Restarting a clean exit in a
//! tight loop would be worse than staying down, so the first exit after a *stable* run restarts
//! immediately, and repeated fast failures walk a short ladder.

use std::time::Duration;

/// Delays for consecutive failures, then the last one repeats.
pub const LADDER: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// A child that stayed up this long is considered healthy: the ladder resets.
pub const STABLE_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    /// Consecutive short-lived exits.
    failures: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitVerdict {
    /// Restart after `delay` from now.
    Restart { delay: Duration, failures: u32 },
    /// Give up; the user must retry (or the command is wrong).
    Stop { failures: u32 },
}

impl Backoff {
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// A run that stayed up long enough earns a fresh ladder.
    pub fn observe_stable(&mut self) {
        self.failures = 0;
    }

    /// The child exited after `uptime`.
    ///
    /// `gave_up` is set when the last spawn attempt itself failed (binary missing, EACCES): those
    /// never reach a run, so they count immediately and the ladder still applies.
    pub fn observe_exit(&mut self, uptime: Option<Duration>, gave_up: bool) -> ExitVerdict {
        if let Some(up) = uptime
            && up >= STABLE_AFTER
        {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        if gave_up {
            let delay = LADDER[(self.failures as usize - 1).min(LADDER.len() - 1)];
            return ExitVerdict::Restart { delay, failures: self.failures };
        }
        let delay = LADDER[(self.failures as usize - 1).min(LADDER.len() - 1)];
        ExitVerdict::Restart { delay, failures: self.failures }
    }

    /// Human-readable status for the reconnect row.
    pub fn describe(&self) -> Option<String> {
        (self.failures > 0).then(|| format!("restarting (attempt {})", self.failures + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_failure_restarts_quickly() {
        let mut b = Backoff::default();
        assert_eq!(
            b.observe_exit(Some(Duration::from_millis(20)), false),
            ExitVerdict::Restart { delay: Duration::from_millis(100), failures: 1 }
        );
    }

    #[test]
    fn ladder_climbs_then_stays() {
        let mut b = Backoff::default();
        let delays: Vec<Duration> = (0..7)
            .map(|_| match b.observe_exit(Some(Duration::from_millis(1)), false) {
                ExitVerdict::Restart { delay, .. } => delay,
                ExitVerdict::Stop { .. } => Duration::ZERO,
            })
            .collect();
        assert_eq!(
            delays,
            vec![
                Duration::from_millis(100),
                Duration::from_millis(500),
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(5),
            ]
        );
    }

    #[test]
    fn a_stable_run_resets_the_ladder() {
        let mut b = Backoff::default();
        for _ in 0..3 {
            b.observe_exit(Some(Duration::from_millis(5)), false);
        }
        assert_eq!(b.failures(), 3);
        assert_eq!(
            b.observe_exit(Some(STABLE_AFTER), false),
            ExitVerdict::Restart { delay: Duration::from_millis(100), failures: 1 }
        );
    }

    #[test]
    fn spawn_failures_use_the_same_ladder() {
        let mut b = Backoff::default();
        for _ in 0..2 {
            b.observe_exit(None, true);
        }
        assert_eq!(
            b.observe_exit(None, true),
            ExitVerdict::Restart { delay: Duration::from_secs(1), failures: 3 }
        );
    }
}
