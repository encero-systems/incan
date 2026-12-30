//! The compiler worker's executable entry. The worker host (`incan_worker_host_native`) owns the private socket, peer
//! identity, the `incan.compiler-worker/1` protocol and every lifecycle decision. This entry asks the host for one
//! request at a time, runs it through the entry point its short-lived command uses, and gives the host the outcome
//! together with the process's physical footprint. A compiler panic is contained here and the adapter's process-global
//! state restored, so the host answers a typed compiler fault and decides what happens next.
//!
//! Bootstrap boundary (DD-0013, "Language and platform boundary", adaptation 3): besides the entry itself, the Rust
//! kept here is what dev.8 Incan cannot express. Redirecting the process console for one activation
//! ([`crate::console`]) needs FFI that Incan refuses as unsafe. Footprint readings live in the platform resource probe,
//! and returning freed heap in the platform's `release_free_heap`. The caller watch is a thread that observes the
//! caller's socket while the compiler runs: dev.8 Incan cannot hand a socket to a thread, because a closure for
//! `std::thread::spawn` cannot own a value without a native `Clone`, and shared carriers (`Arc`, channels, the
//! platform's `Connection`) lack retained `Send` evidence. What a departed caller means is the host's decision
//! (`incan_worker_host_native::abandon`).

use std::path::Path;

use incan_driver::invocation_inputs::{InvocationInputs, InvocationScope};
use incan_driver::sources::discard_import_capture;
use incan_worker_host_native::{ActivationOutcome, CompileRequest, WorkerActivation, WorkerCommand, WorkerHost};

use crate::console;
use crate::frontend::UnitCompiled;
use crate::memory_readings::{footprint, live_heap};

mod abandonment;

use abandonment::Abandonment;

/// Serve the requests the worker host admits until it retires.
pub(crate) fn serve(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let arguments = crate::owner_scope::without_label(arguments);
    let startup = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::start_worker",
        launch_identity = arguments.get(1).map_or("", String::as_str),
    )
    .entered();
    // The worker outlives the command that started it, so nothing else ends a linker that it leaves behind.
    #[cfg(windows)]
    incan_platform_clock::end_children_with_this_process()?;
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
    // A file that cannot be emptied keeps older text before the new; the request does not depend on it.
    #[cfg(windows)]
    let _ = console::empty_error_file();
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

#[cfg(test)]
mod tests {
    use super::serve;

    /// Why the worker does not start with these arguments. Their paths are relative, which is refused after the count.
    fn refusal(arguments: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let arguments = arguments
            .iter()
            .map(|&argument| argument.to_owned())
            .collect::<Vec<_>>();
        Ok(serve(&arguments).err().ok_or("the worker started")?.to_string())
    }

    /// The label of the owner's scope is accepted as the last argument and not counted; another one more is refused.
    #[test]
    fn the_owner_scope_is_not_one_of_the_worker_s_arguments() -> Result<(), Box<dyn std::error::Error>> {
        const SCOPE: &str = "--owner-scope=my folder:7/a.lock";
        let paths = "must be absolute";
        assert!(refusal(&["socket", "7", "ready", "home"])?.contains(paths));
        assert!(refusal(&["socket", "7", "ready", "home", SCOPE])?.contains(paths));
        assert!(refusal(&["socket", "7", "ready", "home", "authority", SCOPE])?.contains(paths));
        assert!(refusal(&["socket", "7", "ready", SCOPE])?.starts_with("usage: "));
        assert!(refusal(&["socket", "7", "ready", "home", "authority", "--other=x"])?.starts_with("usage: "));
        assert!(refusal(&["socket", "7", "ready", "home", "authority", SCOPE, SCOPE])?.starts_with("usage: "));
        Ok(())
    }
}
