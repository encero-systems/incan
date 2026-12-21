//! Release external weak index registrations with the installed interface that owns them.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use super::{ModuleDependencyInterface, ModuleDependencyInterfaceSnapshot};

/// Lazily initialized state owned by one installed interface.
#[derive(Clone, Debug, Default)]
pub(super) struct InterfaceState {
    /// Deterministic receipt for all provider-owned tables.
    pub(super) snapshot: OnceLock<ModuleDependencyInterfaceSnapshot>,
    releases: InterfaceReleases,
}

/// Deferred release actions owned by exactly one installed interface allocation.
#[derive(Default)]
struct InterfaceReleases(OnceLock<Arc<Mutex<InterfaceReleaseState>>>);

#[derive(Default)]
struct InterfaceReleaseState {
    next: u64,
    actions: HashMap<u64, Box<dyn FnOnce() + Send>>,
}

/// Cancels an interface release action if its external registration goes away first.
#[derive(Debug)]
pub struct DependencyInterfaceRelease {
    state: Weak<Mutex<InterfaceReleaseState>>,
    slot: u64,
}

impl Drop for DependencyInterfaceRelease {
    /// Discard this callback without retaining the installed interface or any previous registration.
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            let removed = state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .actions
                .remove(&self.slot);
            drop(removed);
        }
    }
}

impl Clone for InterfaceReleases {
    /// A separately rebound interface has no weak index registrations of its own.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl fmt::Debug for InterfaceReleases {
    /// Describe the registrations without exposing captured state.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("InterfaceReleases").finish_non_exhaustive()
    }
}

impl Drop for InterfaceReleases {
    /// Release each registered index entry after the last strong interface handle drops.
    fn drop(&mut self) {
        if let Some(state) = self.0.get_mut() {
            let actions = std::mem::take(&mut state.lock().unwrap_or_else(PoisonError::into_inner).actions);
            for release in actions.into_values() {
                release();
            }
        }
    }
}

impl ModuleDependencyInterface {
    /// Invoke an external weak index callback when this interface drops while the registration is live.
    /// The callback must not hold a strong reference to this interface.
    pub fn on_release(&self, release: impl FnOnce() + Send + 'static) -> Option<DependencyInterfaceRelease> {
        let state = self.state.releases.0.get_or_init(Arc::default);
        let mut pending = state.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = pending.next;
        pending.next = slot.checked_add(1)?;
        pending.actions.insert(slot, Box::new(release));
        Some(DependencyInterfaceRelease {
            state: Arc::downgrade(state),
            slot,
        })
    }
}
