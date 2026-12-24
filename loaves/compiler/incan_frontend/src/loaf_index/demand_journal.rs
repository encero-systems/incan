//! Activation-owned refusals and deferred publication of overload observations.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::{LoafIndexError, RustLookupCapture};

thread_local! {
    static TRIALS: RefCell<Vec<Trial>> = const { RefCell::new(Vec::new()) };
}

/// Precedence within one provider, in the order the demand gate reported before journaling.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum DemandKind {
    Manifest,
    Summary,
    Vocabulary,
    Surface,
    Install,
    PathInstall,
    Scoped,
}

#[derive(Clone, Debug, Default)]
struct Refusals {
    provider: Option<(String, DemandKind, LoafIndexError)>,
    rust: Option<LoafIndexError>,
}

impl Refusals {
    /// Keep the first category of the first provider while retaining first-arrival order for Rust.
    fn append(&mut self, other: Self) {
        if let Some((key, kind, error)) = other.provider {
            self.provider(&key, kind, &error);
        }
        if self.rust.is_none() {
            self.rust = other.rust;
        }
    }

    /// Retain the provider refusal only if it wins in catalog and category order.
    fn provider(&mut self, key: &str, kind: DemandKind, error: &LoafIndexError) {
        if self
            .provider
            .as_ref()
            .is_none_or(|(earlier, category, _)| (key, kind) < (earlier.as_str(), *category))
        {
            self.provider = Some((key.to_owned(), kind, error.clone()));
        }
    }

    /// A successful checkpoint has no refusal to revisit after publication.
    fn check(&self) -> Result<(), LoafIndexError> {
        self.provider
            .as_ref()
            .map(|(_, _, error)| error)
            .or(self.rust.as_ref())
            .map_or(Ok(()), |error| Err(error.clone()))
    }
}

/// Each request retains the smallest refusal that could fail it. Error-free reads do not enter this journal.
#[derive(Clone, Debug, Default)]
pub(super) struct DemandJournal(Arc<JournalState>);

#[derive(Debug, Default)]
struct JournalState {
    committed: Mutex<Refusals>,
    active: AtomicUsize,
}

/// Candidate-local state is visible only to the checker thread making that trial.
struct Trial {
    journal: DemandJournal,
    refusals: Refusals,
    capture: Option<RustLookupCapture>,
}

/// The lexical checker holds this while evaluating candidate arguments. Its drop discards an unfinished trial.
pub(crate) struct DemandTrial {
    journal: DemandJournal,
    active: bool,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

/// The completed candidate's observations, published only if its lexical and checker delta is selected.
pub(crate) struct TrialDemands {
    journal: DemandJournal,
    refusals: Refusals,
    capture: Option<RustLookupCapture>,
}

impl DemandJournal {
    /// Start a candidate with its own witness writer when the request uses Rust witness publication.
    pub(super) fn trial(&self, witness: bool) -> DemandTrial {
        self.0.active.fetch_add(1, Ordering::Relaxed);
        TRIALS.with_borrow_mut(|trials| {
            trials.push(Trial {
                journal: self.clone(),
                refusals: Refusals::default(),
                capture: witness.then(RustLookupCapture::default),
            });
        });
        DemandTrial {
            journal: self.clone(),
            active: true,
            _thread: std::marker::PhantomData,
        }
    }

    /// Read the existing capture directly when no trial is active.
    pub(super) fn observe<T>(
        &self,
        root: Option<&RustLookupCapture>,
        read: impl FnOnce(&RustLookupCapture) -> T,
    ) -> Option<T> {
        let root = root?;
        if self.0.active.load(Ordering::Relaxed) == 0 {
            return Some(read(root));
        }
        let candidate = self.with_trial(|trial| trial.capture.clone()).flatten();
        Some(read(candidate.as_ref().unwrap_or(root)))
    }

    /// Only error paths touch the journal outside overload selection.
    pub(super) fn provider(&self, key: &str, kind: DemandKind, error: &LoafIndexError) {
        if self
            .with_trial(|trial| trial.refusals.provider(key, kind, error))
            .is_none()
        {
            self.0
                .committed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .provider(key, kind, error);
        }
    }

    /// Rust lookup order is observed directly rather than inferred from the provider inventory.
    pub(super) fn rust(&self, error: LoafIndexError) {
        let mut error = Some(error);
        if self
            .with_trial(|trial| {
                if trial.refusals.rust.is_none() {
                    trial.refusals.rust = error.take();
                }
            })
            .is_none()
        {
            let mut committed = self.0.committed.lock().unwrap_or_else(PoisonError::into_inner);
            if committed.rust.is_none() {
                committed.rust = error;
            }
        }
    }

    /// An answer after a refused candidate observation cannot be shared as an admitted lookup-order winner.
    pub(super) fn trial_refused(&self) -> bool {
        self.with_trial(|trial| trial.refusals.check().is_err())
            .unwrap_or_default()
    }

    /// Validate only recorded refusals. Untouched providers have no journal entry or scan cost.
    pub(super) fn check(&self) -> Result<(), LoafIndexError> {
        self.0.committed.lock().unwrap_or_else(PoisonError::into_inner).check()
    }

    /// Prefetch keeps previous refusals and gives pending work its own activation.
    pub(super) fn prefetch(&self) -> Self {
        let committed = self.0.committed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Self(Arc::new(JournalState {
            committed: Mutex::new(committed),
            active: AtomicUsize::new(0),
        }))
    }

    /// Target the most recent trial for this request, without sharing it with another checker thread.
    fn with_trial<T>(&self, read: impl FnOnce(&mut Trial) -> T) -> Option<T> {
        if self.0.active.load(Ordering::Relaxed) == 0 {
            return None;
        }
        TRIALS.with_borrow_mut(|trials| {
            trials
                .iter_mut()
                .rev()
                .find(|trial| Arc::ptr_eq(&trial.journal.0, &self.0))
                .map(read)
        })
    }

    /// Close the last scope of this request on the current thread.
    fn pop(&self) -> Option<Trial> {
        let trial = TRIALS.with_borrow_mut(|trials| {
            let position = trials
                .iter()
                .rposition(|trial| Arc::ptr_eq(&trial.journal.0, &self.0))?;
            Some(trials.remove(position))
        });
        if trial.is_some() {
            self.0.active.fetch_sub(1, Ordering::Relaxed);
        }
        trial
    }
}

impl DemandTrial {
    /// Suspend this trial's output until the overload result is known.
    pub(crate) fn finish(mut self) -> Option<TrialDemands> {
        let trial = self.journal.pop()?;
        self.active = false;
        Some(TrialDemands {
            journal: trial.journal,
            refusals: trial.refusals,
            capture: trial.capture,
        })
    }
}

impl Drop for DemandTrial {
    /// Refusals and witnesses are private until an explicit selection publishes them.
    fn drop(&mut self) {
        if self.active {
            self.journal.pop();
        }
    }
}

impl TrialDemands {
    /// Publish into the enclosing candidate, or into the request when the outermost candidate wins.
    pub(crate) fn publish(self, root: Option<&RustLookupCapture>) {
        let Self {
            journal,
            refusals,
            capture,
        } = self;
        let mut refusals = Some(refusals);
        if journal
            .with_trial(|parent| {
                if let Some(refusals) = refusals.take() {
                    parent.refusals.append(refusals);
                }
            })
            .is_none()
            && let Some(refusals) = refusals
        {
            journal
                .0
                .committed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .append(refusals);
        }
        if let Some(capture) = capture {
            journal.observe(root, |target| target.append(capture));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DemandJournal, DemandKind, LoafIndexError, RustLookupCapture};
    use crate::loaf_index::RustLookupWitness;
    use std::sync::Arc;

    /// A nested winner belongs to its containing candidate. Provider order still outranks Rust lookup order.
    #[test]
    fn only_a_selected_trial_publishes_demands() -> Result<(), Box<dyn std::error::Error>> {
        let journal = DemandJournal::default();
        let capture = RustLookupCapture::default();
        let refusal = |key: &str| LoafIndexError::DuplicateKey { key: key.to_owned() };

        let trial = journal.trial(true);
        let nested = journal.trial(true);
        journal.provider("earliest", DemandKind::Manifest, &refusal("rejected"));
        journal.observe(Some(&capture), |selected| {
            if let Ok(mut witnesses) = selected.0.lock() {
                witnesses.insert("rejected".into(), Ok(Arc::new(RustLookupWitness::default())));
            }
        });
        nested.finish().ok_or("nested trial missing")?.publish(Some(&capture));
        drop(trial.finish());
        journal.check()?;
        assert!(capture.0.lock().map_err(|why| why.to_string())?.is_empty());

        let trial = journal.trial(true);
        journal.rust(refusal("first Rust lookup"));
        journal.rust(refusal("later Rust lookup"));
        journal.provider("same", DemandKind::Scoped, &refusal("later category"));
        journal.provider("same", DemandKind::Summary, &refusal("selected summary"));
        journal.provider("z", DemandKind::Manifest, &refusal("later provider"));
        trial.finish().ok_or("selected trial missing")?.publish(Some(&capture));
        assert_eq!(journal.check(), Err(refusal("selected summary")));
        assert_eq!(journal.prefetch().check(), Err(refusal("selected summary")));
        Ok(())
    }
}
