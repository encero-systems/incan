//! Initialize closed decorated callables once, and register declaration names independently of their signatures.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use incan_std_primitives::errors::raise_value_error;

use crate::initialization_claims::{Claim, ClaimKey, Settlement, claim, settle};

/// Dynamic callable names, indexed first by declaring module and then by callable address.
static NAMES: LazyLock<Mutex<HashMap<String, HashMap<usize, String>>>> = LazyLock::new(Mutex::default);

/// Lock the mutex, recovering the guard from a poisoned lock instead of panicking.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Replace an equal pointer's name only inside its declaring module.
fn record_name(module: String, address: usize, name: String) {
    locked(&NAMES).entry(module).or_default().insert(address, name);
}

/// Register a declaration and publish its closed callable once, never holding a lock across user code.
///
/// `publisher` is the address of `publish` and identifies this instance's storage within its compiled unit. A
/// recursive initialization, on this thread or through threads that wait on each other, is refused. A panic while
/// publishing releases the claim before it resumes, so no other caller waits on an abandoned claim.
pub fn initialize_binding(
    module: String,
    instance: String,
    publish: fn(),
    publisher: usize,
    original: usize,
    name: String,
) {
    record_name(module, original, name);
    let key = ClaimKey::Binding { publisher, instance };
    match claim(&key) {
        Claim::Ready => return,
        Claim::Reentered => raise_value_error(&format!("recursive initialization of decorated callable '{key}'")),
        Claim::Owner => {}
    }
    match std::panic::catch_unwind(publish) {
        Ok(()) => settle(&key, Settlement::Ready),
        Err(payload) => {
            settle(&key, Settlement::Released);
            std::panic::resume_unwind(payload);
        }
    }
}

/// Register the checked declaration name when its function value is materialized, regardless of its signature.
pub fn register_callable_name(module: String, address: usize, name: String) {
    record_name(module, address, name);
}

/// The declaration name registered for this module's function value, or `<callable>` when none was.
pub fn callable_name(module: String, address: usize) -> String {
    locked(&NAMES)
        .get(&module)
        .and_then(|names| names.get(&address))
        .cloned()
        .unwrap_or_else(|| "<callable>".to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Barrier, LazyLock, mpsc};
    use std::time::Duration;

    use super::initialize_binding;

    static BOTH_PUBLISHERS: LazyLock<Barrier> = LazyLock::new(|| Barrier::new(2));
    static FIRST_A: AtomicBool = AtomicBool::new(true);
    static FIRST_B: AtomicBool = AtomicBool::new(true);

    /// Declare a binding whose storage is identified by the publisher's function address.
    fn binding(name: &str, publish: fn()) {
        let address = (publish as *const ()).addr();
        initialize_binding(
            "cycle-probe".into(),
            name.into(),
            publish,
            address,
            address,
            name.into(),
        );
    }

    /// The first initializer waits until the second thread has claimed its binding before entering it.
    fn publish_a() {
        if FIRST_A.swap(false, Ordering::Relaxed) {
            BOTH_PUBLISHERS.wait();
            binding("b", publish_b);
        }
    }

    /// The second initializer enters the first binding after both claims have been acquired.
    fn publish_b() {
        if FIRST_B.swap(false, Ordering::Relaxed) {
            BOTH_PUBLISHERS.wait();
            binding("a", publish_a);
        }
    }

    /// Closing a cross-thread cycle unwinds one publisher and releases the other to publish.
    #[test]
    fn a_binding_cycle_between_threads_releases_both_claims() -> Result<(), Box<dyn std::error::Error>> {
        let (send, receive) = mpsc::channel();
        for (name, publish) in [("a", publish_a as fn()), ("b", publish_b as fn())] {
            let send = send.clone();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(|| binding(name, publish)).map_err(|payload| {
                    payload
                        .downcast::<String>()
                        .map_or_else(|_| String::new(), |message| *message)
                });
                let _ = send.send(result);
            });
        }
        let timeout = Duration::from_secs(3);
        let first = receive.recv_timeout(timeout)?;
        let second = receive.recv_timeout(timeout)?;
        assert_ne!(first.is_ok(), second.is_ok());
        assert!(
            first
                .and(second)
                .is_err_and(|message| message.starts_with("ValueError: recursive initialization"))
        );
        binding("a", publish_a);
        binding("b", publish_b);
        Ok(())
    }
}
