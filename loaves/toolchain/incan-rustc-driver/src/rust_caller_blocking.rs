//! Emit synchronous entry points over the caller projection's existing async boundaries.

use std::fmt::Write as _;

use crate::rust_caller::INCAN_MODULE;

/// Emit one thread-local polling loop per carrier with blocking demand. Its waker remembers a wake that happens
/// before parking, including a wake delivered by a reactor on another thread. Runtime services remain host-owned.
pub(super) const EXECUTOR: &str = r#"
mod __incan_executor {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread;

    struct Signal {
        thread: thread::Thread,
        ready: AtomicBool,
    }

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.ready.store(true, Ordering::Release);
            self.thread.unpark();
        }
    }

    /// Poll the future on this thread until it returns, parking between wakeups.
    pub(super) fn wait<F: Future>(future: F) -> F::Output {
        let signal = Arc::new(Signal { thread: thread::current(), ready: AtomicBool::new(false) });
        let waker = Waker::from(Arc::clone(&signal));
        let mut context = Context::from_waker(&waker);
        let mut future = pin!(future);
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            while !signal.ready.swap(false, Ordering::Acquire) {
                thread::park();
            }
        }
    }
}
"#;

/// Forward the written arguments to the existing async boundary, preserving its error, borrow and capability policy.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_wrapper(
    source: &mut String,
    name: &str,
    generics: &str,
    parameters: &[String],
    result: &str,
    predicates: &str,
    application: &str,
) {
    let count = parameters.len();
    let parameters = parameters
        .iter()
        .map(|parameter| parameter.strip_prefix("mut ").unwrap_or(parameter))
        .collect::<Vec<_>>()
        .join(", ");
    let arguments = (0..count)
        .map(|index| format!("arg{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        source,
        "/// Polls the Incan future on the calling thread. This wrapper creates and owns no runtime.\n\
         /// Any runtime services the export uses must be provided by the host.\n\
         pub fn r#{name}{generics}({parameters}) -> {result}{predicates} {{\n\
             super::__incan_executor::wait(super::{INCAN_MODULE}::r#{name}{application}({arguments}))\n\
         }}"
    );
}
