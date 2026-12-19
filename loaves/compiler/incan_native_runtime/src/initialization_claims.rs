//! Once-only initialization claims and the threads waiting on their owners.
//!
//! The thread that claims an initialization runs it and settles the claim. Another thread waits for the owner, unless
//! the owner already waits, directly or through other owners, on the caller: that wait would never end, so the caller
//! receives the answer its own thread receives on reentry. Every claim shares one table and one wait graph, so a
//! cycle is found whichever initializations it passes through.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};

/// One once-only initialization in the process.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ClaimKey {
    /// A decorated binding instance, in the storage its compiled publisher's address selects.
    Binding { publisher: usize, instance: String },
    /// One module's computed statics, by compiled unit and local module key.
    Module { unit: u64, module: i64 },
}

/// What claiming an initialization decided for the calling thread.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    /// The caller runs the initializer and must settle the claim.
    Owner,
    /// The initialization completed earlier.
    Ready,
    /// The caller owns the claim, or the owner waits on the caller: the wait could never end.
    Reentered,
}

/// How an owner settles its claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settlement {
    /// The initialization completed; later claims return `Ready`.
    Ready,
    /// The initializer unwound; the next claim starts it again.
    Released,
}

/// An active claim with its sleeping waiters, or a completed initialization.
enum ClaimState {
    Active {
        owner: ThreadId,
        waiters: HashSet<ThreadId>,
        /// Created when the first waiter arrives and released by the last waiter to return.
        changed: Option<Arc<Condvar>>,
    },
    Ready,
}

/// Claim states and the wait graph share one lock, so a settled claim never leaves a stale dependency.
#[derive(Default)]
struct Claims {
    states: HashMap<ClaimKey, ClaimState>,
    /// Each sleeping waiter and the owner it waits for. Settling a claim removes its waiters' entries.
    waiting_on: HashMap<ThreadId, ThreadId>,
}

static CLAIMS: LazyLock<Mutex<Claims>> = LazyLock::new(Mutex::default);

/// Lock the claims. No user code runs under this lock, so a poisoned guard still holds consistent claims.
fn locked() -> MutexGuard<'static, Claims> {
    CLAIMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Claim an initialization, or wait for its owner until the claim is settled.
///
/// A completed initialization costs one lock and one keyed lookup. Only the first claim of a key copies it.
#[must_use = "an owner must settle its claim, or every later claim of the key waits forever"]
pub(crate) fn claim(key: &ClaimKey) -> Claim {
    let mut claims = locked();
    loop {
        let Claims { states, waiting_on } = &mut *claims;
        let changed = match states.get_mut(key) {
            Some(ClaimState::Ready) => return Claim::Ready,
            None => {
                let owner = thread::current().id();
                let waiters = HashSet::new();
                states.insert(
                    key.clone(),
                    ClaimState::Active {
                        owner,
                        waiters,
                        changed: None,
                    },
                );
                return Claim::Owner;
            }
            Some(ClaimState::Active {
                owner,
                waiters,
                changed,
            }) => {
                let current = thread::current().id();
                if closes_cycle(waiting_on, current, *owner) {
                    return Claim::Reentered;
                }
                waiting_on.insert(current, *owner);
                waiters.insert(current);
                Arc::clone(changed.get_or_insert_with(Arc::default))
            }
        };
        claims = changed.wait(claims).unwrap_or_else(PoisonError::into_inner);
    }
}

/// Follow the waiting owners once. The graph stays acyclic because every wait first checks its own path.
fn closes_cycle(waiting_on: &HashMap<ThreadId, ThreadId>, waiter: ThreadId, mut owner: ThreadId) -> bool {
    while owner != waiter {
        let Some(next) = waiting_on.get(&owner) else {
            return false;
        };
        owner = *next;
    }
    true
}

/// Settle the caller's claim, retire its waiters' dependencies and wake them to look again.
pub(crate) fn settle(key: &ClaimKey, settlement: Settlement) {
    let mut claims = locked();
    let Claims { states, waiting_on } = &mut *claims;
    let previous = match settlement {
        Settlement::Ready => states
            .get_mut(key)
            .map(|state| std::mem::replace(state, ClaimState::Ready)),
        Settlement::Released => states.remove(key),
    };
    let Some(ClaimState::Active { waiters, changed, .. }) = previous else {
        return;
    };
    for waiter in &waiters {
        waiting_on.remove(waiter);
    }
    drop(claims);
    if let Some(changed) = changed {
        changed.notify_all();
    }
}

impl fmt::Display for ClaimKey {
    /// Name the initialization as a diagnostic names it.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Binding { instance, .. } => formatter.write_str(instance),
            Self::Module { unit, module } => write!(formatter, "module {module} of unit {unit:#018x}"),
        }
    }
}
