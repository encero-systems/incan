//! Active whole-loop static loans share their read guard with recursive readers on the same thread.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Deref;
use std::rc::{Rc, Weak};
use std::sync::{PoisonError, RwLock, RwLockReadGuard};

thread_local! {
    /// Only live loop loans are indexed; their last owner removes the weak entry.
    static ACTIVE: RefCell<HashMap<usize, Weak<dyn Any>>> = RefCell::new(HashMap::new());
}

/// A checked static read owns its lock, or shares an enclosing loop's lock without reacquiring it.
pub struct StaticReadGuard<T: 'static>(ReadStorage<T>);

/// Immediate observations avoid allocating a lease when no enclosing loop holds this storage.
enum ReadStorage<T: 'static> {
    /// The ordinary observation owns the real read lock.
    Immediate(RwLockReadGuard<'static, T>),
    /// A loop or recursive observation retains one active whole-loop lease.
    Loop(Rc<LoopLease<T>>),
}

/// One loop loan owns the real guard until the final recursive reader or nested loop leaves.
struct LoopLease<T: 'static> {
    key: usize,
    guard: RwLockReadGuard<'static, T>,
}

impl<T> Drop for LoopLease<T> {
    /// Remove accounting before the final field drop releases the actual lock.
    fn drop(&mut self) {
        // TLS teardown may already have destroyed the index; it owns no strong lease and needs no cleanup then.
        let _ = ACTIVE.try_with(|active| active.borrow_mut().remove(&self.key));
    }
}

impl<T> Deref for StaticReadGuard<T> {
    type Target = T;

    /// The returned loan is bounded by this guard, including when it shares an enclosing loop's lease.
    fn deref(&self) -> &T {
        match &self.0 {
            ReadStorage::Immediate(guard) => guard,
            ReadStorage::Loop(lease) => &lease.guard,
        }
    }
}

/// Find the active loan for this exact lock allocation, without acquiring any lock or copying its payload.
fn active_lease<T: 'static>(cell: &'static RwLock<T>) -> Option<Rc<LoopLease<T>>> {
    let key = std::ptr::from_ref(cell).addr();
    ACTIVE
        .with(|active| active.borrow().get(&key).and_then(Weak::upgrade))
        .and_then(|lease| lease.downcast::<LoopLease<T>>().ok())
}

/// Read under an enclosing loop's loan when present; otherwise take the ordinary shared observation guard.
pub fn static_cell_read<T: 'static>(cell: &'static RwLock<T>) -> StaticReadGuard<T> {
    StaticReadGuard(match active_lease(cell) {
        Some(lease) => ReadStorage::Loop(lease),
        None => ReadStorage::Immediate(cell.read().unwrap_or_else(PoisonError::into_inner)),
    })
}

/// Acquire a checked whole-loop loan, sharing any same-thread enclosing loan of this exact storage.
///
/// The compiler proves that the scope cannot write this storage or suspend. The handle is thread-local and cannot
/// be sent to another task. No payload is copied; the last owner releases the actual read lock and the index entry.
pub fn static_loop_guard<T: 'static>(cell: &'static RwLock<T>) -> StaticReadGuard<T> {
    if let Some(lease) = active_lease(cell) {
        return StaticReadGuard(ReadStorage::Loop(lease));
    }
    let key = std::ptr::from_ref(cell).addr();
    let lease = Rc::new(LoopLease {
        key,
        guard: cell.read().unwrap_or_else(PoisonError::into_inner),
    });
    let erased: Rc<dyn Any> = lease.clone();
    ACTIVE.with(|active| active.borrow_mut().insert(key, Rc::downgrade(&erased)));
    StaticReadGuard(ReadStorage::Loop(lease))
}

/// Lend the payload through the exact native guard owner retained by the compiler's cleanup paths.
pub fn static_guard_value<T: 'static>(guard: &StaticReadGuard<T>) -> &T {
    guard
}

#[cfg(test)]
mod tests {
    use super::{ACTIVE, static_cell_read, static_loop_guard};
    use std::sync::{Barrier, LazyLock, RwLock};

    /// Two tasks lend non-Clone elements concurrently, recursive readers reuse the active lock, and every normal
    /// or error exit removes its loan before an exclusive writer proceeds.
    #[test]
    fn static_loop_guards_lend_and_release() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        struct NoCopy(i64);
        static ROWS: LazyLock<RwLock<Vec<NoCopy>>> = LazyLock::new(|| RwLock::new(vec![NoCopy(3), NoCopy(5)]));
        let together = Barrier::new(2);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                let guard = static_loop_guard(&ROWS);
                together.wait();
                assert_eq!(guard.iter().map(|value| value.0).sum::<i64>(), 8);
                assert_eq!(static_cell_read(&ROWS)[1].0, 5);
                let nested = static_loop_guard(&ROWS);
                assert_eq!(nested[0].0, 3);
                assert_eq!(ACTIVE.with(|active| active.borrow().len()), 1);
            });
            let second = scope.spawn(|| {
                let guard = static_loop_guard(&ROWS);
                together.wait();
                assert_eq!(static_cell_read(&ROWS)[0].0, guard[0].0);
                assert!(ROWS.try_write().is_err());
            });
            first.join().map_err(|_| "first static reader panicked")?;
            second.join().map_err(|_| "second static reader panicked")?;
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        assert!(ROWS.try_write().is_ok());
        {
            let guard = static_loop_guard(&ROWS);
            let enumerated = crate::enumerate_list_view(&guard);
            assert_eq!(enumerated.len(), 2);
            assert!(std::ptr::eq(enumerated.get(1).1, &guard[1]));
            let zipped = crate::zip_list_view(&guard, &guard[..1]);
            assert_eq!(zipped.len(), 1);
            assert!(std::ptr::eq(zipped.get(0).0, zipped.get(0).1));
            let sorted = crate::sorted_list_view(&guard);
            assert_eq!(sorted.len(), 2);
            assert!(std::ptr::eq(sorted.get(0), &guard[0]));
        }
        let unwind = std::panic::catch_unwind(|| {
            let _guard = static_loop_guard(&ROWS);
            std::panic::resume_unwind(Box::new("expected unwind"));
        });
        assert!(unwind.is_err());
        assert!(ROWS.try_write().is_ok());
        {
            let guard = static_loop_guard(&ROWS);
            let reader = static_cell_read(&ROWS);
            drop(guard);
            assert!(
                ROWS.try_write().is_err(),
                "a recursive reader still owns its shared lease"
            );
            assert_eq!(reader[1].0, 5);
        }
        assert!(ROWS.try_write().is_ok());
        let early_error = || -> Result<(), &'static str> {
            let _guard = static_loop_guard(&ROWS);
            Err("expected exit")
        };
        assert!(early_error().is_err());
        assert!(ROWS.try_write().is_ok());
        assert!(ACTIVE.with(|active| active.borrow().is_empty()));
        Ok(())
    }
}
