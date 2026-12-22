//! Every lock on a static's storage, and the per-thread record that refuses to wait for a lock the same thread
//! already holds. Active whole-loop static loans share their read guard with recursive readers on the same thread.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::{Rc, Weak};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

thread_local! {
    /// Only live loop loans are indexed; their last owner removes the weak entry.
    static ACTIVE: RefCell<HashMap<usize, Weak<dyn Any>>> = RefCell::new(HashMap::new());
    /// The static locks this thread holds outside a loop loan, by storage address, innermost last. A thread holds a
    /// few at most, so a short vector is searched rather than hashed.
    static HELD: RefCell<Vec<(usize, Access)>> = const { RefCell::new(Vec::new()) };
}

/// How a thread holds a static's lock.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// One entry of this thread's record, removed when the guard that owns it is dropped.
struct Holding(usize);

impl Drop for Holding {
    /// Remove the innermost entry for this storage. TLS teardown may already have destroyed the record.
    fn drop(&mut self) {
        let _ = HELD.try_with(|held| {
            let mut held = held.borrow_mut();
            if let Some(position) = held.iter().rposition(|(key, _)| *key == self.0) {
                held.remove(position);
            }
        });
    }
}

/// Record that this thread takes `access` to the storage at `key`, after `refuse_own_wait` lets it.
fn hold(key: usize, access: Access, owner: &'static str) -> Holding {
    refuse_own_wait(key, access, owner);
    HELD.with(|held| held.borrow_mut().push((key, access)));
    Holding(key)
}

/// Fail naming the static when this thread already holds the storage at `key` in a mode that conflicts with
/// `access`: the lock would wait for its own thread forever. A change also conflicts with this thread's loop lease.
fn refuse_own_wait(key: usize, access: Access, owner: &'static str) {
    let held = HELD.with(|held| {
        held.borrow()
            .iter()
            .rev()
            .find(|(held_key, held_access)| {
                *held_key == key && (access == Access::Write || *held_access == Access::Write)
            })
            .map(|(_, held_access)| *held_access)
    });
    let leased = || ACTIVE.with(|active| active.borrow().contains_key(&key));
    let held = held.or_else(|| (access == Access::Write && leased()).then_some(Access::Read));
    let Some(held) = held else { return };
    let (state, attempt) = match (held, access) {
        (Access::Read, _) => ("is being read", "change"),
        (Access::Write, Access::Write) => ("is being changed", "change"),
        (Access::Write, Access::Read) => ("is being changed", "read"),
    };
    incan_std_primitives::errors::raise(format!(
        "static `{}` {state} by this thread, so this {attempt} of it would wait for itself forever; read or \
         change it through the value already in use, or take the value into a local first",
        static_name(owner)
    ));
}

/// The source name of a static from its native initializer, `__incan_static_init_<module hex>_<name hex>...`.
/// Decoded only to name the static in a failure.
fn static_name(owner: &str) -> String {
    let decode = |hex: &str| {
        (0..hex.len())
            .step_by(2)
            .filter_map(|at| hex.get(at..at + 2).and_then(|byte| u8::from_str_radix(byte, 16).ok()))
            .map(char::from)
            .collect::<String>()
    };
    let mut parts = owner.trim_start_matches("__incan_static_init_").split('_');
    match (parts.next(), parts.next()) {
        (Some(module), Some(name)) if !name.is_empty() => format!("{}.{}", decode(module), decode(name)),
        _ => owner.to_owned(),
    }
}

/// A checked static read owns its lock, or shares an enclosing loop's lock without reacquiring it.
pub struct StaticReadGuard<T: 'static>(ReadStorage<T>);

/// Immediate observations avoid allocating a lease when no enclosing loop holds this storage.
enum ReadStorage<T: 'static> {
    /// The ordinary observation owns the real read lock and its entry in this thread's record.
    Immediate(RwLockReadGuard<'static, T>, Holding),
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
            ReadStorage::Immediate(guard, _) => guard,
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

/// Read under an enclosing loop's loan when present; otherwise take the ordinary shared observation guard. `owner`
/// is the static's native initializer name, used only to name it in a failure.
pub fn static_cell_read<T: 'static>(cell: &'static RwLock<T>, owner: &'static str) -> StaticReadGuard<T> {
    StaticReadGuard(match active_lease(cell) {
        Some(lease) => ReadStorage::Loop(lease),
        None => {
            let holding = hold(std::ptr::from_ref(cell).addr(), Access::Read, owner);
            ReadStorage::Immediate(cell.read().unwrap_or_else(PoisonError::into_inner), holding)
        }
    })
}

/// An exclusive static guard and its entry in this thread's record.
pub struct StaticWriteGuard<T: 'static> {
    guard: RwLockWriteGuard<'static, T>,
    _holding: Holding,
}

impl<T> Deref for StaticWriteGuard<T> {
    type Target = T;

    /// The returned loan is bounded by this guard.
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for StaticWriteGuard<T> {
    /// The returned exclusive loan is bounded by this guard.
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// Take a static's exclusive guard, recovering a poisoned lock. Fails naming the static instead of waiting when this
/// thread already reads or changes it.
pub fn static_cell_write<T: 'static>(cell: &'static RwLock<T>, owner: &'static str) -> StaticWriteGuard<T> {
    let holding = hold(std::ptr::from_ref(cell).addr(), Access::Write, owner);
    StaticWriteGuard {
        guard: cell.write().unwrap_or_else(PoisonError::into_inner),
        _holding: holding,
    }
}

/// Acquire a checked whole-loop loan, sharing any same-thread enclosing loan of this exact storage.
///
/// The compiler proves that the scope cannot write this storage or suspend. The handle is thread-local and cannot
/// be sent to another task. No payload is copied; the last owner releases the actual read lock and the index entry.
pub fn static_loop_guard<T: 'static>(cell: &'static RwLock<T>, owner: &'static str) -> StaticReadGuard<T> {
    if let Some(lease) = active_lease(cell) {
        return StaticReadGuard(ReadStorage::Loop(lease));
    }
    let key = std::ptr::from_ref(cell).addr();
    // A loan's read is recorded by its index entry; only a conflicting exclusive hold is checked here.
    refuse_own_wait(key, Access::Read, owner);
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
    use super::{ACTIVE, HELD, static_cell_read, static_cell_write, static_loop_guard};
    use std::sync::{Barrier, LazyLock, RwLock};

    /// The native initializer name of `main.ROWS`.
    const OWNER: &str = "__incan_static_init_6d61696e_524f5753";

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
                let guard = static_loop_guard(&ROWS, OWNER);
                together.wait();
                assert_eq!(guard.iter().map(|value| value.0).sum::<i64>(), 8);
                assert_eq!(static_cell_read(&ROWS, OWNER)[1].0, 5);
                let nested = static_loop_guard(&ROWS, OWNER);
                assert_eq!(nested[0].0, 3);
                assert_eq!(ACTIVE.with(|active| active.borrow().len()), 1);
            });
            let second = scope.spawn(|| {
                let guard = static_loop_guard(&ROWS, OWNER);
                together.wait();
                assert_eq!(static_cell_read(&ROWS, OWNER)[0].0, guard[0].0);
                assert!(ROWS.try_write().is_err());
            });
            first.join().map_err(|_| "first static reader panicked")?;
            second.join().map_err(|_| "second static reader panicked")?;
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        assert!(ROWS.try_write().is_ok());
        {
            let guard = static_loop_guard(&ROWS, OWNER);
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
            let _guard = static_loop_guard(&ROWS, OWNER);
            std::panic::resume_unwind(Box::new("expected unwind"));
        });
        assert!(unwind.is_err());
        assert!(ROWS.try_write().is_ok());
        {
            let guard = static_loop_guard(&ROWS, OWNER);
            let reader = static_cell_read(&ROWS, OWNER);
            drop(guard);
            assert!(
                ROWS.try_write().is_err(),
                "a recursive reader still owns its shared lease"
            );
            assert_eq!(reader[1].0, 5);
        }
        assert!(ROWS.try_write().is_ok());
        let early_error = || -> Result<(), &'static str> {
            let _guard = static_loop_guard(&ROWS, OWNER);
            Err("expected exit")
        };
        assert!(early_error().is_err());
        assert!(ROWS.try_write().is_ok());
        assert!(ACTIVE.with(|active| active.borrow().is_empty()));
        Ok(())
    }

    /// A thread that already holds a static fails naming it, instead of waiting for itself, when it reads that
    /// static under its own exclusive guard or changes it under its own read or loop guard. Other threads wait as
    /// before, and every failure leaves the record empty and the lock free.
    #[test]
    fn a_thread_never_waits_for_its_own_static_guard() -> Result<(), Box<dyn std::error::Error>> {
        static ROWS: LazyLock<RwLock<Vec<i64>>> = LazyLock::new(|| RwLock::new(vec![3, 5]));
        let failure = |attempt: fn()| -> Result<String, Box<dyn std::error::Error>> {
            let payload = std::panic::catch_unwind(attempt)
                .err()
                .ok_or("same-thread lock did not fail")?;
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .ok_or("same-thread lock failed without a message")?;
            // A failure under an exclusive guard poisons the lock, which every later guard recovers.
            assert!(
                !matches!(ROWS.try_write(), Err(std::sync::TryLockError::WouldBlock)),
                "a failed lock left the static locked"
            );
            assert!(HELD.with(|held| held.borrow().is_empty()));
            Ok(message)
        };
        let read_under_write = failure(|| {
            let mut guard = static_cell_write(&ROWS, OWNER);
            guard.push(static_cell_read(&ROWS, OWNER).len() as i64);
        })?;
        assert!(read_under_write.contains("static `main.ROWS` is being changed by this thread, so this read"));
        let write_under_read = failure(|| {
            let guard = static_cell_read(&ROWS, OWNER);
            static_cell_write(&ROWS, OWNER).push(guard[0]);
        })?;
        assert!(write_under_read.contains("static `main.ROWS` is being read by this thread, so this change"));
        let write_under_loop = failure(|| {
            let guard = static_loop_guard(&ROWS, OWNER);
            static_cell_write(&ROWS, OWNER).push(guard[0]);
        })?;
        assert!(write_under_loop.contains("is being read by this thread"));
        let loop_under_write = failure(|| {
            let _guard = static_cell_write(&ROWS, OWNER);
            let _ = static_loop_guard(&ROWS, OWNER).len();
        })?;
        assert!(loop_under_write.contains("is being changed by this thread"));
        {
            let outer = static_cell_read(&ROWS, OWNER);
            let inner = static_cell_read(&ROWS, OWNER);
            assert_eq!(outer[0] + inner[1], 8);
        }
        std::thread::scope(|scope| {
            let guard = static_cell_read(&ROWS, OWNER);
            let writer = scope.spawn(|| static_cell_write(&ROWS, OWNER).push(7));
            assert_eq!(guard.len(), 2);
            drop(guard);
            writer.join().map_err(|_| "another thread's write failed")
        })?;
        assert_eq!(static_cell_read(&ROWS, OWNER).len(), 3);
        assert!(HELD.with(|held| held.borrow().is_empty()));
        Ok(())
    }
}
