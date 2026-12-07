//! The brakes on what the cloud model costs (ADR-155). They live in the [`Chat`](super::Chat), not
//! in a provider, so saving the cloud settings (which builds a new provider) keeps today's count.
//! They are in memory: a restart starts the day again. A brake, not a ledger.
//!
//! - A cap on cloud turns per account and day ([`CLOUD_TURNS_PER_ACCOUNT_PER_DAY`]).
//! - An instance-wide token ceiling for the day. Tokens are reserved with an estimate when a
//!   request starts and settled with the real usage, so concurrent turns cannot all pass before
//!   the usage is known. Players may use at most half of it, so they cannot use up the day's
//!   budget of DM chats and suggestions.
//!
//! Days end at UTC midnight.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};

use uuid::Uuid;

/// Cloud turns one account may start in a day.
pub const CLOUD_TURNS_PER_ACCOUNT_PER_DAY: u32 = 100;

const DAY_MS: i64 = 86_400_000;

/// Why a cloud call failed, in terms a DM can act on (the card shows one sentence for each).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudError {
    KeyRejected,
    ModelNotFound,
    RateLimited,
    OverCeiling,
}

impl CloudError {
    const fn code(self) -> u8 {
        match self {
            Self::KeyRejected => 1,
            Self::ModelNotFound => 2,
            Self::RateLimited => 3,
            Self::OverCeiling => 4,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::KeyRejected),
            2 => Some(Self::ModelNotFound),
            3 => Some(Self::RateLimited),
            4 => Some(Self::OverCeiling),
            _ => None,
        }
    }
}

/// A turn that would pass the ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverCeiling;

/// Tokens set aside for one request, until [`CloudSpend::settle`].
#[derive(Debug)]
#[must_use = "settle the reservation with the real usage"]
pub struct Reservation {
    day: i64,
    tokens: u64,
    player: bool,
}

#[derive(Debug, Default)]
struct Day {
    /// The day number (days since the Unix epoch, UTC).
    number: i64,
    turns: HashMap<Uuid, u32>,
    tokens: u64,
    player_tokens: u64,
}

/// The counters. Cheap to share: held in an `Arc` by the chat and by every cloud provider.
#[derive(Debug, Default)]
pub struct CloudSpend {
    day: Mutex<Day>,
    last_error: AtomicU8,
}

fn day_of(now_ms: i64) -> i64 {
    now_ms.div_euclid(DAY_MS)
}

impl CloudSpend {
    fn today(&self, now_ms: i64) -> std::sync::MutexGuard<'_, Day> {
        let mut day = self.day.lock().unwrap_or_else(PoisonError::into_inner);
        let number = day_of(now_ms);
        if day.number != number {
            *day = Day {
                number,
                ..Day::default()
            };
        }
        day
    }

    /// Counts one more cloud turn of `user` today. `Err` carries the seconds until the next UTC
    /// midnight, when the cap resets.
    pub fn admit(&self, user: Uuid, now_ms: i64) -> Result<(), u64> {
        let mut day = self.today(now_ms);
        let turns = day.turns.entry(user).or_insert(0);
        if *turns >= CLOUD_TURNS_PER_ACCOUNT_PER_DAY {
            let next = (day_of(now_ms) + 1) * DAY_MS;
            return Err(u64::try_from((next - now_ms) / 1000).unwrap_or(1).max(1));
        }
        *turns += 1;
        Ok(())
    }

    /// Sets `tokens` aside against today's `ceiling`; players count against half of it too.
    pub fn reserve(
        &self,
        tokens: u64,
        ceiling: u32,
        player: bool,
        now_ms: i64,
    ) -> Result<Reservation, OverCeiling> {
        let mut day = self.today(now_ms);
        let ceiling = u64::from(ceiling);
        if day.tokens.saturating_add(tokens) > ceiling
            || (player && day.player_tokens.saturating_add(tokens) > ceiling / 2)
        {
            self.last_error
                .store(CloudError::OverCeiling.code(), Ordering::SeqCst);
            return Err(OverCeiling);
        }
        day.tokens += tokens;
        if player {
            day.player_tokens += tokens;
        }
        Ok(Reservation {
            day: day.number,
            tokens,
            player,
        })
    }

    /// Replaces the estimate with what the request really used (also `0` for one that failed).
    pub fn settle(&self, reservation: Reservation, used: u64) {
        let mut day = self.day.lock().unwrap_or_else(PoisonError::into_inner);
        if day.number != reservation.day {
            return;
        }
        day.tokens = day.tokens.saturating_sub(reservation.tokens).saturating_add(used);
        if reservation.player {
            day.player_tokens = day
                .player_tokens
                .saturating_sub(reservation.tokens)
                .saturating_add(used);
        }
    }

    /// Tokens used and set aside today.
    pub fn tokens_today(&self, now_ms: i64) -> u64 {
        self.today(now_ms).tokens
    }

    /// Cloud turns `user` started today.
    pub fn turns_today(&self, user: Uuid, now_ms: i64) -> u32 {
        self.today(now_ms).turns.get(&user).copied().unwrap_or(0)
    }

    pub fn set_error(&self, error: CloudError) {
        self.last_error.store(error.code(), Ordering::SeqCst);
    }

    pub fn clear_error(&self) {
        self.last_error.store(0, Ordering::SeqCst);
    }

    /// Why the last cloud call failed, until a call works or the DM changes the settings.
    pub fn last_error(&self) -> Option<CloudError> {
        CloudError::from_code(self.last_error.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: i64 = 12 * 3_600_000;

    #[test]
    fn an_account_gets_a_hundred_cloud_turns_a_day() {
        let spend = CloudSpend::default();
        let user = Uuid::from_u128(1);
        for _ in 0..CLOUD_TURNS_PER_ACCOUNT_PER_DAY {
            spend.admit(user, NOON).expect("within the cap");
        }
        let wait = spend.admit(user, NOON).expect_err("the 101st");
        assert_eq!(wait, 12 * 3600);
        // Someone else is not held back, and the next UTC day starts again.
        spend.admit(Uuid::from_u128(2), NOON).expect("another account");
        spend.admit(user, NOON + DAY_MS / 2).expect("after midnight");
        assert_eq!(spend.turns_today(user, NOON + DAY_MS / 2), 1);
    }

    #[test]
    fn reservations_are_settled_with_the_real_usage() {
        let spend = CloudSpend::default();
        let first = spend.reserve(600, 1000, false, NOON).expect("fits");
        assert!(
            spend.reserve(600, 1000, false, NOON).is_err(),
            "concurrent turns count"
        );
        assert_eq!(spend.last_error(), Some(CloudError::OverCeiling));
        spend.settle(first, 100);
        assert_eq!(spend.tokens_today(NOON), 100);
        let _second = spend.reserve(600, 1000, false, NOON).expect("room again");
    }

    #[test]
    fn players_may_use_half_the_ceiling_and_the_dm_the_rest() {
        let spend = CloudSpend::default();
        let _player = spend.reserve(500, 1000, true, NOON).expect("half");
        assert!(
            spend.reserve(1, 1000, true, NOON).is_err(),
            "a player is past their share"
        );
        let _dm = spend
            .reserve(500, 1000, false, NOON)
            .expect("the DM still has the other half");
    }

    #[test]
    fn the_ceiling_resets_at_utc_midnight() {
        let spend = CloudSpend::default();
        let _held = spend.reserve(1000, 1000, false, NOON).expect("all of it");
        assert!(spend.reserve(1, 1000, false, NOON).is_err());
        let _next = spend
            .reserve(1000, 1000, false, NOON + DAY_MS / 2)
            .expect("a new day");
    }

    #[test]
    fn the_last_error_is_kept_until_cleared() {
        let spend = CloudSpend::default();
        assert_eq!(spend.last_error(), None);
        spend.set_error(CloudError::KeyRejected);
        assert_eq!(spend.last_error(), Some(CloudError::KeyRejected));
        spend.clear_error();
        assert_eq!(spend.last_error(), None);
    }
}
