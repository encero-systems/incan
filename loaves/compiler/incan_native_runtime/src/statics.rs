//! Persistent scalar and text cells for canonical storage slots, process-wide as the language's statics are.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::initialization_claims::{Claim, ClaimKey, Settlement, claim, settle};

/// Exact compiled-crate ID and its local slot or module key.
type CellKey = (u64, i64);

/// One typed cell table, keyed by unit and slot in that unit. No user code runs under the lock.
pub(crate) struct Cells<T>(LazyLock<Mutex<HashMap<CellKey, T>>>);

impl<T: Clone> Cells<T> {
    /// An empty table, created on first use.
    pub(crate) const fn new() -> Self {
        Self(LazyLock::new(|| Mutex::new(HashMap::new())))
    }

    /// Lock this table, recovering its contents if a thread panicked while holding it.
    fn guard(&self) -> MutexGuard<'_, HashMap<CellKey, T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cell's current value, or its declared initial value before any write.
    pub(crate) fn read(&self, unit: u64, slot: i64, initial: T) -> T {
        match self.guard().get(&(unit, slot)) {
            Some(value) => value.clone(),
            None => initial,
        }
    }

    /// Replace this unit's value at `slot`.
    pub(crate) fn write(&self, unit: u64, slot: i64, value: T) {
        self.guard().insert((unit, slot), value);
    }
}

static INTEGER_CELLS: Cells<i64> = Cells::new();
static FLOAT_CELLS: Cells<f64> = Cells::new();
static BOOLEAN_CELLS: Cells<bool> = Cells::new();
static TEXT_CELLS: Cells<String> = Cells::new();

/// Copy the unit's current text value or return its declared initial value.
pub fn read_static_text_in_unit(unit: u64, slot: i64, initial: String) -> String {
    TEXT_CELLS.read(unit, slot, initial)
}

/// Replace the unit's text cell.
pub fn write_static_text_in_unit(unit: u64, slot: i64, value: String) {
    TEXT_CELLS.write(unit, slot, value);
}

/// Read the unit's current integer value or return its declared initial value.
pub fn read_static_int_in_unit(unit: u64, slot: i64, initial: i64) -> i64 {
    INTEGER_CELLS.read(unit, slot, initial)
}

/// Persist an integer assignment to the unit's cell.
pub fn write_static_int_in_unit(unit: u64, slot: i64, value: i64) {
    INTEGER_CELLS.write(unit, slot, value);
}

/// Read the unit's current float value or return its declared initial value.
pub fn read_static_float_in_unit(unit: u64, slot: i64, initial: f64) -> f64 {
    FLOAT_CELLS.read(unit, slot, initial)
}

/// Persist a float assignment to the unit's cell.
pub fn write_static_float_in_unit(unit: u64, slot: i64, value: f64) {
    FLOAT_CELLS.write(unit, slot, value);
}

/// Read the unit's current boolean value or return its declared initial value.
pub fn read_static_bool_in_unit(unit: u64, slot: i64, initial: bool) -> bool {
    BOOLEAN_CELLS.read(unit, slot, initial)
}

/// Persist a boolean assignment to the unit's cell.
pub fn write_static_bool_in_unit(unit: u64, slot: i64, value: bool) {
    BOOLEAN_CELLS.write(unit, slot, value);
}

/// Claim a module's initialization, or wait while another thread initializes it.
///
/// Returns false after completion and on reentry: from the initializing thread, or from a thread whose owner waits on
/// it, which a single thread would see as the same reentry. An initializer that unwound released its claim, so the
/// next caller initializes again and meets the failed static's own error in declaration order.
pub fn begin_unit_module_initialization(unit: u64, module: i64) -> bool {
    claim(&ClaimKey::Module { unit, module }) == Claim::Owner
}

/// Record successful initialization and release callers waiting for this module.
pub fn end_unit_module_initialization(unit: u64, module: i64) {
    settle(&ClaimKey::Module { unit, module }, Settlement::Ready);
}

/// Release the claim of an initializer that is unwinding, waking callers waiting for this module.
pub fn fail_unit_module_initialization(unit: u64, module: i64) {
    settle(&ClaimKey::Module { unit, module }, Settlement::Released);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Barrier, LazyLock, mpsc};
    use std::time::Duration;

    use super::{begin_unit_module_initialization, end_unit_module_initialization, fail_unit_module_initialization};
    use crate::initialize_binding;

    /// The compiled unit of these tests' modules, apart from the behavior tests' unit.
    const UNIT: u64 = 0x5374_6174_6963_0001;
    /// How long a test waits for a thread that must finish.
    const LIMIT: Duration = Duration::from_secs(3);

    /// Run `body` on a new thread and receive its result, or a timeout if it never finishes.
    fn spawned<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(body());
        });
        receive
    }

    /// The initializing thread may reenter, while another thread must wait for the ordered initialization.
    #[test]
    fn competing_module_entry_waits_for_the_initializer() -> Result<(), Box<dyn std::error::Error>> {
        assert!(begin_unit_module_initialization(UNIT, 104));
        assert!(!begin_unit_module_initialization(UNIT, 104));
        let result = spawned(|| begin_unit_module_initialization(UNIT, 104));
        let premature = result.recv_timeout(Duration::from_millis(250));
        end_unit_module_initialization(UNIT, 104);
        assert_eq!(premature, Err(mpsc::RecvTimeoutError::Timeout));
        assert!(!result.recv_timeout(LIMIT)?);
        Ok(())
    }

    /// An unwinding initializer releases its claim: a waiting thread wakes as the next initializer.
    #[test]
    fn a_failed_initialization_passes_the_claim_to_a_waiting_thread() -> Result<(), Box<dyn std::error::Error>> {
        assert!(begin_unit_module_initialization(UNIT, 105));
        let result = spawned(|| {
            let claimed = begin_unit_module_initialization(UNIT, 105);
            if claimed {
                end_unit_module_initialization(UNIT, 105);
            }
            claimed
        });
        let premature = result.recv_timeout(Duration::from_millis(250));
        fail_unit_module_initialization(UNIT, 105);
        assert_eq!(premature, Err(mpsc::RecvTimeoutError::Timeout));
        assert!(result.recv_timeout(LIMIT)?);
        assert!(!begin_unit_module_initialization(UNIT, 105));
        Ok(())
    }

    static BOTH_MODULES: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));

    /// Claim one module, then enter the other thread's module before completing the first.
    fn enter_both(first: i64, second: i64) -> bool {
        assert!(begin_unit_module_initialization(UNIT, first));
        BOTH_MODULES.wait();
        let reentered = begin_unit_module_initialization(UNIT, second);
        end_unit_module_initialization(UNIT, first);
        reentered
    }

    /// Two threads that each enter the other's active module both finish: the thread that would close the wait cycle
    /// proceeds as a reentrant caller, and the other waits for it.
    #[test]
    fn a_module_cycle_between_threads_finishes_both_initializations() -> Result<(), Box<dyn std::error::Error>> {
        let first = spawned(|| enter_both(106, 107));
        let second = spawned(|| enter_both(107, 106));
        assert!(!first.recv_timeout(LIMIT)?);
        assert!(!second.recv_timeout(LIMIT)?);
        assert!(!begin_unit_module_initialization(UNIT, 106));
        assert!(!begin_unit_module_initialization(UNIT, 107));
        Ok(())
    }

    static MODULE_AND_BINDING: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));
    static FIRST_PUBLISH: AtomicBool = AtomicBool::new(true);

    /// A decorated binding whose first publication enters module 108 after the module's owner has claimed it.
    fn publish_entering_the_module() {
        if FIRST_PUBLISH.swap(false, Ordering::Relaxed) {
            MODULE_AND_BINDING.wait();
            std::thread::sleep(Duration::from_millis(50));
            if begin_unit_module_initialization(UNIT, 108) {
                end_unit_module_initialization(UNIT, 108);
            }
        }
    }

    /// Initialize the binding that `publish_entering_the_module` publishes.
    fn binding() {
        let address = (publish_entering_the_module as fn() as *const ()).addr();
        initialize_binding(
            "module-cycle-probe".into(),
            "probe".into(),
            publish_entering_the_module,
            address,
            address,
            "probe".into(),
        );
    }

    /// A wait cycle through a module claim and a decorated binding claim is found in their one wait graph. Whichever
    /// thread closes it receives its own reentry answer, and both threads finish.
    #[test]
    fn a_cycle_through_a_module_and_a_binding_finishes() -> Result<(), Box<dyn std::error::Error>> {
        let module_owner = spawned(|| {
            assert!(begin_unit_module_initialization(UNIT, 108));
            MODULE_AND_BINDING.wait();
            let entered = std::panic::catch_unwind(binding);
            if entered.is_ok() {
                end_unit_module_initialization(UNIT, 108);
            } else {
                fail_unit_module_initialization(UNIT, 108);
            }
            entered.is_ok()
        });
        let publisher = spawned(binding);
        module_owner.recv_timeout(LIMIT)?;
        publisher.recv_timeout(LIMIT)?;
        binding();
        assert!(!begin_unit_module_initialization(UNIT, 108));
        Ok(())
    }
}
