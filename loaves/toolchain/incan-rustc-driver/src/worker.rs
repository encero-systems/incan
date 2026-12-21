//! The compiler worker's executable entry. The worker host (`incan_worker_host_native`) owns the private socket, peer
//! identity, the `incan.compiler-worker/1` protocol and every lifecycle decision. This entry asks the host for one
//! request at a time, runs it through the entry point its short-lived command uses, and gives the host the outcome
//! together with the process's physical footprint. A compiler panic is contained here and the adapter's process-global
//! state restored, so the host answers a typed compiler fault and decides what happens next.
//!
//! Bootstrap boundary (DD-0013, "Language and platform boundary", adaptation 3): besides the entry itself, the Rust
//! kept here is what dev.8 Incan cannot express. Redirecting the process console for one activation (`console`) needs
//! FFI that Incan refuses as unsafe. Footprint readings live in the platform resource probe, and returning freed heap
//! in the platform's `release_free_heap`. The caller watch is a thread that observes the caller's socket while the
//! compiler runs: dev.8 Incan cannot hand a socket to a thread, because a closure for `std::thread::spawn` cannot own a
//! value without a native `Clone`, and shared carriers (`Arc`, channels, the platform's `Connection`) lack retained
//! `Send` evidence. What a departed caller means is the host's decision (`incan_worker_host_native::abandon`).

use std::io::PipeWriter;
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;

use incan_driver::invocation_inputs::{InvocationInputs, InvocationScope};
use incan_driver::sources::discard_import_capture;
use incan_worker_host_native::{
    ActivationOutcome, CallerWatch, CompileRequest, WorkerActivation, WorkerCommand, WorkerHost,
};

use crate::frontend::UnitCompiled;

pub(crate) mod console;

/// Serve the requests the worker host admits until it retires.
pub(crate) fn serve(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let startup = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::start_worker",
        launch_identity = arguments.get(1).map_or("", String::as_str),
    )
    .entered();
    let mut host = incan_worker_host_native::start(arguments, footprint())?;
    let home = incan_worker_host_native::selected_home(&host);
    drop(startup);
    while let Some(activation) = incan_worker_host_native::next_activation(&mut host) {
        match activation {
            WorkerActivation::Compile(request) => {
                let _scope = host.take_context().map(|value| {
                    InvocationScope::enter(InvocationInputs {
                        oven: value.oven,
                        temporary: value.temporary,
                        environment: value.environment,
                    })
                });
                let mut timing = crate::native_timing::Timing::requested();
                let watch = incan_worker_host_native::caller_watch(&mut host)
                    .map(|watch| Abandonment::watch(watch, request.retire_after));
                let outcome = activate(&request, &host);
                if !matches!(
                    (&request.command, &outcome),
                    (WorkerCommand::RustImports, ActivationOutcome::Exited(0))
                ) {
                    discard_import_capture();
                }
                let keep_path_artifacts = !request.retire_after && matches!(&outcome, ActivationOutcome::Exited(_));
                incan_frontend::loaf_index::settle_retained_loaves(keep_path_artifacts);
                timing.mark("worker_compiled");
                // Disarm before replying. A one-activation process has no next caller, so its observer can end with it.
                drop(watch);
                if request.retire_after {
                    timing.mark("worker_observer_detached");
                } else {
                    timing.mark("worker_observer_joined");
                    incan_platform_clock::release_free_heap();
                    timing.mark("worker_heap_released");
                }
                let resident_bytes = footprint();
                let live_bytes = live_heap();
                tracing::trace!(
                    target: "incan::invocation",
                    physical_bytes = resident_bytes,
                    live_bytes,
                    one_activation = request.retire_after,
                    "compiler worker settlement"
                );
                incan_worker_host_native::complete(&mut host, &outcome, resident_bytes, live_bytes);
                crate::native_timing::record_resident_stores(resident_stores);
                timing.mark("worker_completed");
            }
            WorkerActivation::Record(request) => {
                let context = host.take_context();
                let authority = context.as_ref().map_or(home.as_str(), |value| value.authority.as_str());
                let reply = crate::compiler_record_service::activate(request, authority);
                incan_frontend::loaf_index::settle_retained_loaves(true);
                incan_platform_clock::release_free_heap();
                incan_worker_host_native::complete_record(&mut host, reply, footprint(), live_heap());
            }
            WorkerActivation::Idle => {
                crate::test_planning::release_abandoned();
                release_idle();
                host.refresh_idle_footprint(footprint());
            }
        }
    }
    Ok(())
}

/// Run one admitted request with its caller's console files and working directory. The reported status is the one
/// the short-lived command exits with: its own status, or the status of a returned error, which [`crate::report`]
/// prints as `main` does. A panic is contained and reported as such once the adapter's state is usable again.
fn activate(request: &CompileRequest, host: &WorkerHost) -> ActivationOutcome {
    let console = match console::Capture::open(
        Path::new(&request.stdout),
        Path::new(&request.stderr),
        Path::new(&request.cwd),
    ) {
        Ok(console) => console,
        Err(error) => return ActivationOutcome::Unavailable(error.to_string()),
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&request.command, &request.arguments, host)
    }));
    let ended = match outcome {
        Ok(Ok(ended)) => ended,
        Ok(Err(error)) => ActivationOutcome::Exited(crate::report(error.as_ref()).into()),
        Err(_) => {
            // The panic hook already wrote the payload to the caller's captured stderr; the protocol answers a fault.
            crate::adapter::recover();
            ActivationOutcome::Panicked
        }
    };
    if let Err(error) = console.restore() {
        return ActivationOutcome::UnsafeCleanup(format!("compiler console restore failed: {error}"));
    }
    ended
}

/// Run one request through the entry point its short-lived command uses, returning that command's status. A unit
/// asks the host after lowering whether this process's footprint hands rustc to the caller; if so, its outcome is the
/// handoff it wrote.
fn run(
    command: &WorkerCommand,
    arguments: &[String],
    host: &WorkerHost,
) -> Result<ActivationOutcome, Box<dyn std::error::Error>> {
    let status = match command {
        WorkerCommand::Unit => {
            let hands_off = || incan_worker_host_native::hands_rustc_off(host, footprint());
            return Ok(match crate::frontend::compile_resident(arguments, &hands_off)? {
                UnitCompiled::InProcess => ActivationOutcome::Exited(0),
                UnitCompiled::HandedOff(path) => ActivationOutcome::HandedOff(path.to_string_lossy().into_owned()),
            });
        }
        WorkerCommand::Check => crate::check(arguments, true)?,
        WorkerCommand::Format => crate::format(arguments)?,
        WorkerCommand::SourceFiles => crate::source_files(arguments)?,
        WorkerCommand::TestPlan => crate::test_planning::request(arguments).map(|()| 0)?,
        WorkerCommand::RustImports => crate::rust_imports::export(arguments, true).map(|()| 0)?,
    };
    Ok(ActivationOutcome::Exited(status.into()))
}

/// The idle turn returns scratch heap and preserves the exact module-sized reuse state selected on later requests.
fn release_idle() {
    use crate::native_timing::release_idle_owner;

    discard_import_capture();
    release_idle_owner("external verification", crate::adapter::release_external_verification);
    release_idle_owner("checked pages", crate::frontend::decoded_pages::release);
    release_idle_owner(
        "namespace scratch",
        crate::frontend::namespace_pages::release_idle_scratch,
    );
    release_idle_owner("Loaf readings", incan_frontend::loaf_index::release_every_loaf_reading);
    release_idle_owner(
        "lowering scratch",
        incan_lowering::resident_products::release_idle_scratch,
    );
    incan_platform_clock::release_free_heap();
    tracing::trace!(
        target: "incan::invocation",
        physical_bytes = footprint(),
        live_bytes = live_heap(),
        "compiler worker idle"
    );
    crate::native_timing::record_resident_stores(resident_stores);
}

/// What this worker keeps between requests, store by store: the values kept and the bytes they were read from.
fn resident_stores() -> Vec<(&'static str, usize, u64)> {
    let (pages, page_bytes) = crate::frontend::decoded_pages::inventory();
    let mut stores = vec![("checked pages", pages, page_bytes)];
    stores.extend(crate::frontend::namespace_pages::resident_inventory());
    stores.extend(incan_frontend::loaf_index::retained_inventory());
    stores.extend(incan_lowering::resident_products::resident_inventory());
    stores
}

/// The process's physical footprint in bytes, or -1 when it cannot be read.
pub(crate) fn footprint() -> i64 {
    incan_platform_clock::current_process_footprint()
        .ok()
        .and_then(|bytes| i64::try_from(bytes).ok())
        .unwrap_or(-1)
}

/// libmalloc's statistics of the process's zones (`malloc_statistics_t`).
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct MallocStatistics {
    blocks_in_use: libc::c_uint,
    size_in_use: libc::size_t,
    max_size_in_use: libc::size_t,
    size_allocated: libc::size_t,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// libmalloc: sum the statistics of `zone`, or of every zone when null, into `stats`.
    fn malloc_zone_statistics(zone: *mut libc::c_void, stats: *mut MallocStatistics);
}

/// The bytes in live allocations, which the worker host judges retention by: the allocator keeps blocks a compile
/// freed resident, so the physical footprint overstates what the worker holds. -1 when it cannot be read.
#[cfg(target_os = "macos")]
pub(crate) fn live_heap() -> i64 {
    let mut stats = MallocStatistics::default();
    // SAFETY: a null zone asks libmalloc to sum every zone into `stats`, a valid exclusive out-parameter.
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    i64::try_from(stats.size_in_use).unwrap_or(-1)
}

/// Other systems judge retention by the physical footprint.
#[cfg(not(target_os = "macos"))]
pub(crate) fn live_heap() -> i64 {
    -1
}

/// Observes an activation's caller while the compiler runs and hands a caller that left to the host's `abandon`,
/// which withdraws the worker's socket and ends the process. Ending the watch closes its wake pipe, which ends the
/// observing thread at once, so an activation's reply never waits on the observer.
struct Abandonment {
    wake: Option<PipeWriter>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// A one-activation process ends its observer with itself after disarming it.
    retiring: bool,
}

impl Abandonment {
    /// Start observing the caller the host lent for this activation.
    fn watch(watch: CallerWatch, retiring: bool) -> Self {
        let Ok(descriptor) = RawFd::try_from(watch.descriptor) else {
            return Self::unobserved();
        };
        let mut observer = Self::observe(descriptor, move || incan_worker_host_native::abandon(&watch));
        observer.retiring = retiring;
        observer
    }

    /// Run `left` on an observing thread once the caller's side of `caller` closes, until the watch ends. Without a
    /// wake pipe the activation runs unobserved, as one whose descriptor cannot be watched does.
    fn observe(caller: RawFd, left: impl FnOnce() + Send + 'static) -> Self {
        let Ok((woken, wake)) = std::io::pipe() else {
            return Self::unobserved();
        };
        let thread = std::thread::spawn(move || {
            if caller_left(caller, woken.as_raw_fd()) {
                left();
            }
        });
        Self {
            wake: Some(wake),
            thread: Some(thread),
            retiring: false,
        }
    }

    /// A watch that observes nothing.
    fn unobserved() -> Self {
        Self {
            wake: None,
            thread: None,
            retiring: false,
        }
    }
}

impl Drop for Abandonment {
    /// Stop observing once the activation has ended, before its reply is sent: closing the wake pipe ends the
    /// observing thread's wait at once. Resident workers join before descriptor reuse; retiring workers end the
    /// disarmed observer with their process.
    fn drop(&mut self) {
        drop(self.wake.take());
        if let Some(thread) = self.thread.take()
            && !self.retiring
        {
            let _ = thread.join();
        }
    }
}

/// Wait until the caller's side of the connection closes (true) or the watch ends and closes the wake pipe (false).
/// A caller sends nothing more while it waits; bytes it sends anyway stay for the host, and the observer then waits on
/// the wake pipe alone for 100 ms at a time, so readable bytes do not keep this thread busy.
fn caller_left(caller: RawFd, wake: RawFd) -> bool {
    loop {
        let mut descriptors = [readable(caller), readable(wake)];
        // SAFETY: both descriptors are initialized and open for this call: the host keeps the caller's connection open
        // until the watch ends, and the observing thread owns the wake pipe's reading end.
        if unsafe { libc::poll(descriptors.as_mut_ptr(), 2, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if descriptors[1].revents != 0 {
            return false;
        }
        if descriptors[0].revents & libc::POLLHUP != 0 {
            return true;
        }
        let mut byte = [0_u8; 1];
        // SAFETY: the buffer is one writable byte and the descriptor is the caller's open connection.
        if unsafe { libc::recv(caller, byte.as_mut_ptr().cast(), 1, libc::MSG_PEEK) } == 0 {
            return true;
        }
        let mut wake_only = [readable(wake)];
        // SAFETY: the observing thread owns the wake pipe's reading end for the duration of this call.
        if unsafe { libc::poll(wake_only.as_mut_ptr(), 1, 100) } > 0 {
            return false;
        }
    }
}

/// A poll entry that waits for `descriptor` to become readable or hang up.
fn readable(descriptor: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd: descriptor,
        events: libc::POLLIN,
        revents: 0,
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::Abandonment;

    /// Ending an active watch wakes its observer before replying to the connected caller.
    #[test]
    fn ending_a_watch_does_not_wait_for_the_connected_caller() -> Result<(), Box<dyn std::error::Error>> {
        let (caller, _peer) = UnixStream::pair()?;
        let (left, reported) = mpsc::channel();
        let watch = Abandonment::observe(caller.as_raw_fd(), move || {
            let _ = left.send(());
        });
        // The observer is now waiting on the caller, which stays connected, as during a short activation.
        std::thread::sleep(Duration::from_millis(20));
        let ending = Instant::now();
        drop(watch);
        let waited = ending.elapsed();
        assert!(waited < Duration::from_millis(50), "ending the watch waited {waited:?}");
        assert!(reported.try_recv().is_err(), "a connected caller was reported as gone");
        Ok(())
    }

    /// A departed caller is reported while the activation is still running.
    #[test]
    fn a_caller_that_leaves_during_the_activation_is_reported() -> Result<(), Box<dyn std::error::Error>> {
        let (caller, peer) = UnixStream::pair()?;
        let (left, reported) = mpsc::channel();
        let watch = Abandonment::observe(caller.as_raw_fd(), move || {
            let _ = left.send(());
        });
        drop(peer);
        reported.recv_timeout(Duration::from_secs(5))?;
        drop(watch);
        Ok(())
    }
}
