//! Who is answering, and who waits (ADR-149). One GPU serves everyone, so model turns queue first
//! in, first out (the semaphore of model slots on [`super::Chat`]); this module holds the two
//! small registries around it: the turns in flight, one per person, and the tickets of the turns
//! waiting for a slot, which say where in the line someone stands.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug)]
struct Running {
    conversation: Uuid,
    /// The player a DM's turn reads as, when it is not the owner's own view.
    viewing: Option<Uuid>,
    cancel: CancellationToken,
}

/// The turns running now: at most one per person, in any conversation and under any view.
#[derive(Debug, Default)]
pub struct InFlight {
    running: Mutex<HashMap<Uuid, Running>>,
}

impl InFlight {
    /// Claims the person's one slot for a turn in `conversation`. `None` when they already have a
    /// turn running. The slot is released when the guard is dropped, whatever ends the turn.
    pub fn try_begin(
        self: &Arc<Self>,
        owner: Uuid,
        conversation: Uuid,
        viewing: Option<Uuid>,
        cancel: CancellationToken,
    ) -> Option<InFlightGuard> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&owner) {
            return None;
        }
        running.insert(
            owner,
            Running {
                conversation,
                viewing,
                cancel,
            },
        );
        Some(InFlightGuard {
            registry: Arc::clone(self),
            owner,
        })
    }

    /// Cancels the person's running turn when it is in `conversation`. Whether one was running.
    pub fn cancel(&self, owner: Uuid, conversation: Uuid) -> bool {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        match running.get(&owner) {
            Some(turn) if turn.conversation == conversation => {
                turn.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    /// Cancels the person's running turn, in whatever conversation. Whether one was running.
    pub fn cancel_owner(&self, owner: Uuid) -> bool {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        running.get(&owner).is_some_and(|turn| {
            turn.cancel.cancel();
            true
        })
    }

    /// Cancels every running turn that reads as `player` (a DM viewing as them).
    pub fn cancel_viewing(&self, player: Uuid) {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        for turn in running.values().filter(|turn| turn.viewing == Some(player)) {
            turn.cancel.cancel();
        }
    }

    /// Whether a turn of this person is running in `conversation`.
    pub fn is_running(&self, owner: Uuid, conversation: Uuid) -> bool {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&owner)
            .is_some_and(|turn| turn.conversation == conversation)
    }
}

/// A person's claim on the in-flight registry; dropping it frees the claim.
#[derive(Debug)]
pub struct InFlightGuard {
    registry: Arc<InFlight>,
    owner: Uuid,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.registry
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.owner);
    }
}

/// The turns waiting for a model slot, in the order they got in line.
#[derive(Debug, Default)]
pub struct Line {
    waiting: Mutex<BTreeSet<u64>>,
    next: AtomicU64,
}

impl Line {
    /// Gets in line.
    pub fn enter(self: &Arc<Self>) -> Ticket {
        let number = self.next.fetch_add(1, Ordering::SeqCst);
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(number);
        Ticket {
            line: Arc::clone(self),
            number,
        }
    }
}

/// A place in line, given up when dropped.
#[derive(Debug)]
pub struct Ticket {
    line: Arc<Line>,
    number: u64,
}

impl Ticket {
    /// Where this turn stands among those waiting: 1 is next.
    pub fn position(&self) -> u32 {
        let waiting = self.line.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let ahead = waiting.range(..self.number).count();
        u32::try_from(ahead + 1).unwrap_or(u32::MAX)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.line
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_turn_per_person_and_the_slot_comes_back() {
        let registry = Arc::new(InFlight::default());
        let (owner, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (a, b) = (Uuid::from_u128(10), Uuid::from_u128(11));
        let guard = registry
            .try_begin(owner, a, None, CancellationToken::new())
            .expect("free");
        assert!(
            registry
                .try_begin(owner, b, None, CancellationToken::new())
                .is_none()
        );
        assert!(
            registry
                .try_begin(other, b, None, CancellationToken::new())
                .is_some()
        );
        assert!(registry.is_running(owner, a));
        assert!(!registry.is_running(owner, b));
        assert!(!registry.cancel(owner, b));
        assert!(registry.cancel(owner, a));
        drop(guard);
        assert!(!registry.is_running(owner, a));
        assert!(
            registry
                .try_begin(owner, b, None, CancellationToken::new())
                .is_some()
        );
    }

    #[test]
    fn positions_follow_the_order_of_entering() {
        let line = Arc::new(Line::default());
        let first = line.enter();
        let second = line.enter();
        let third = line.enter();
        assert_eq!((first.position(), second.position(), third.position()), (1, 2, 3));
        drop(first);
        assert_eq!((second.position(), third.position()), (1, 2));
    }
}
