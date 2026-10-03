//! Time as stored in the database: unix milliseconds (ADR-011).

use time::OffsetDateTime;

pub const SECOND_MS: i64 = 1_000;
pub const HOUR_MS: i64 = 60 * 60 * SECOND_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

pub fn now_ms() -> i64 {
    let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
    i64::try_from(nanos / 1_000_000).expect("the current time fits in i64 milliseconds")
}

pub fn datetime(ms: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

/// The clock behind visits, the feed and `visible_changed_at` (ADR-119): the system time, unless
/// a test sets it. Clones share one clock. Session expiry and other bookkeeping stay on
/// [`now_ms`].
#[derive(Debug, Clone)]
pub struct Clock {
    /// Unix milliseconds set by a test; `i64::MIN` means "use the system time".
    manual: std::sync::Arc<std::sync::atomic::AtomicI64>,
}

const SYSTEM: i64 = i64::MIN;

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl Clock {
    pub fn system() -> Self {
        Self {
            manual: std::sync::Arc::new(std::sync::atomic::AtomicI64::new(SYSTEM)),
        }
    }

    pub fn now_ms(&self) -> i64 {
        match self.manual.load(std::sync::atomic::Ordering::SeqCst) {
            SYSTEM => now_ms(),
            manual => manual,
        }
    }

    /// Stops the clock at `ms` (tests).
    pub fn set(&self, ms: i64) {
        self.manual.store(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Moves a stopped clock forward (tests); a running clock is stopped at now + `ms` first.
    pub fn advance(&self, ms: i64) {
        let now = self.now_ms();
        self.set(now.saturating_add(ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_milliseconds() {
        let now = now_ms();
        let back = datetime(now).unix_timestamp_nanos() / 1_000_000;
        assert_eq!(i64::try_from(back).expect("fits"), now);
    }
}
