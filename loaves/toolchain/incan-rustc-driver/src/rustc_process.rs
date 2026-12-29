//! Resume positioned native handoffs and bind governed linker inputs.

use std::path::{Path, PathBuf};

use incan_driver::loaf_publication::StagedLoafPublication;
use incan_driver::unit::UnitKind;
use incan_lowering::PlanModuleSelection;
use serde::{Deserialize, Serialize};

use crate::identity::DriverIdentity;
use crate::native_macro_reach::NativeMacroReach;
use crate::native_shared::wire;
use std::io::Write;

/// The selected products' independent authority, retained across an optional native handoff.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PlanRecordProducts {
    pub(crate) root: PathBuf,
    pub(crate) selection: Option<[u8; 32]>,
}

impl PlanRecordProducts {
    /// Open the staged selection under the digest the caller passed independently from those files.
    pub(crate) fn read_selection(&self) -> Result<Option<PlanModuleSelection>, String> {
        self.selection
            .map(|digest| PlanModuleSelection::read(&self.root, digest))
            .transpose()
            .map_err(String::from)
    }
}

/// Exact links and write destinations included in the positioned handoff's governed macro receipt.
pub(crate) struct MacroHandoff<'a> {
    pub(crate) packet: &'a Path,
    pub(crate) checked_stage: Option<&'a Path>,
    pub(crate) roots: std::collections::BTreeSet<&'a str>,
    pub(crate) source_paths: &'a [String],
    pub(crate) kind: UnitKind,
    pub(crate) externs: &'a [(String, PathBuf)],
    pub(crate) directories: &'a [PathBuf],
    pub(crate) installed: &'a crate::native_shared::InstalledNative,
    pub(crate) shared_store: Option<&'a Path>,
    pub(crate) output: &'a Path,
    pub(crate) unit: &'a str,
    pub(crate) project: &'a Path,
    pub(crate) captured_sources: Option<&'a Path>,
    pub(crate) plan_record_report: Option<&'a Path>,
    pub(crate) plan_record_products: Option<&'a Path>,
    pub(crate) body_count_report: Option<&'a Path>,
    pub(crate) rustc_args: &'a [String],
    pub(crate) linked_archives: &'a [PathBuf],
    pub(crate) publication: Option<&'a StagedLoafPublication>,
}

impl MacroHandoff<'_> {
    /// Bind the native reach and selected carriers to the producer's exact handoff packet.
    pub(crate) fn write(
        self,
        identity: &DriverIdentity,
        reach: &NativeMacroReach,
        digest: [u8; 32],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let carrier_request = self.shared_store.map(|store| {
            crate::native_shared::governed::for_program(
                self.roots,
                self.kind == UnitKind::Test,
                self.externs,
                self.directories,
                self.installed,
                store,
                &identity.sysroot,
            )
        });
        let carrier_selection = carrier_request
            .as_ref()
            .map(|request| request.select(identity))
            .transpose()?;
        let carrier_request = carrier_request.filter(|_| {
            carrier_selection
                .as_ref()
                .is_some_and(crate::native_shared::governed::Selection::needs_producer)
        });
        let receipt = internal_models::NativeMacroReach {
            carrier_request: carrier_request.as_ref().map(|request| request.record()).transpose()?,
            carrier_selection: carrier_selection.map(|selection| selection.record()).transpose()?,
            packet_digest: hex::encode(digest),
            checked_stage: wire::optional(self.checked_stage)?,
            artifacts: wire::path_list(&reach.artifacts)?,
            macros: wire::path_list(&reach.macros)?,
            output: wire::path(self.output)?,
            unit: self.unit.to_owned(),
            project_root: wire::path(self.project)?,
            source_paths: self.source_paths.to_vec(),
            captured_sources: wire::optional(self.captured_sources)?,
            plan_record_report: wire::optional(self.plan_record_report)?,
            plan_record_products: wire::optional(self.plan_record_products)?,
            body_count_report: wire::optional(self.body_count_report)?,
            shared_store: wire::optional(self.shared_store)?,
            carrier_store: wire::optional(self.installed.store.as_deref())?,
            link_tools: wire::path_list(&self.installed.tools)?,
            rustc_args: self.rustc_args.to_vec(),
            linked_archives: wire::path_list(self.linked_archives)?,
            library: self.kind == UnitKind::Library,
            publication_stage: self
                .publication
                .map(StagedLoafPublication::directory_name)
                .map(str::to_owned),
        };
        let path = self.packet.with_extension("rustc-macro-reach");
        let parent = path.parent().ok_or("native handoff receipt has no parent directory")?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(&incan_semantics_core::incan_call!(
            internal_models::encode_native_macro_reach(&receipt)
        )?)?;
        crate::adapter::publish_staged(staged, &path)?;
        Ok(())
    }
}

/// Run native compilation from a handoff file (`--rustc-handoff PATH`) in this fresh process, removing the file once
/// it is read. A failure is printed and exits as the unit's short-lived command would. With `--watch-caller`, stdin
/// is a pipe whose other end the caller holds: once the caller is gone, nothing can take the result, so the process
/// exits at once instead of finishing a compile that holds the unit's native output.
pub(crate) fn serve(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (path, watched) = match arguments {
        [path] => (path, false),
        [path, flag] if flag == "--watch-caller" => (path, true),
        _ => return Err("usage: incan-rustc-driver --rustc-handoff PATH [--watch-caller]".into()),
    };
    if watched {
        #[cfg(unix)]
        let caller = std::os::fd::AsRawFd::as_raw_fd(&std::io::stdin());
        #[cfg(windows)]
        let caller = std::io::stdin();
        std::thread::spawn(move || {
            if caller_pipe_closed(caller) {
                eprintln!("the request that handed off this compile is gone");
                std::process::exit(1);
            }
        });
    }
    compile_packet(Path::new(path), None)
}

/// Wait until every writer of the pipe `caller` has closed (true), or the pipe cannot be watched (false). A caller
/// writes nothing; bytes it writes anyway are read and dropped.
#[cfg(unix)]
pub(crate) fn caller_pipe_closed(caller: std::os::fd::RawFd) -> bool {
    loop {
        let mut descriptor = libc::pollfd {
            fd: caller,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized entry for a descriptor this process keeps open for its lifetime.
        if unsafe { libc::poll(&mut descriptor, 1, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if descriptor.revents & libc::POLLNVAL != 0 {
            return false;
        }
        let mut byte = [0_u8; 1];
        // SAFETY: the buffer is one writable byte and the descriptor is open.
        match unsafe { libc::read(caller, byte.as_mut_ptr().cast(), 1) } {
            0 => return true,
            read if read > 0 => continue,
            _ if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
            _ => return false,
        }
    }
}

/// Wait until every writer of the pipe `caller` has closed (true), or the pipe cannot be read (false). A caller writes
/// nothing; bytes it writes anyway are read and dropped.
#[cfg(windows)]
pub(crate) fn caller_pipe_closed(mut caller: impl std::io::Read) -> bool {
    loop {
        match caller.read(&mut [0_u8; 1]) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

/// Compile through an inherited request stream. One owner holds the exchange directory and supplies exactly one
/// packet per turn. The OS grants this process the same filesystem and execution authority for its whole lifetime.
/// `--native-session` names the one directory outside the exchange that this process may write: the unit's scratch,
/// which stays when the worker retires.
pub(crate) fn serve_worker(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{BufRead, Write, stdin, stdout};

    let [directory, sysroot, options @ ..] = crate::owner_scope::without_label(arguments) else {
        return Err(
            "usage: incan-rustc-driver --rustc-handoff-worker EXCHANGE SYSROOT [--native-session=DIR] [LINK OPTIONS]"
                .into(),
        );
    };
    let exchange = std::fs::canonicalize(directory)?;
    let (session, options) = native_session(options)?;
    let identity = crate::identity::verify(Path::new(sysroot))?;
    let packet = exchange.join("in/request.rustc-handoff");
    let output = exchange.join("out/compiler.stdout");
    let errors = exchange.join("out/compiler.stderr");
    writeln!(stdout(), "incan.rustc-handoff-worker/1")?;
    stdout().flush()?;
    for request in stdin().lock().lines() {
        if request? != "compile" {
            return Err("invalid native compiler worker request".into());
        }
        let console = crate::console::Capture::open_current(&output, &errors)?;
        let result = compile_packet(
            &packet,
            Some(crate::frontend::CheckedWorker {
                identity: &identity,
                exchange: &exchange,
                link_options: options,
                session: session.as_deref(),
            }),
        );
        let status = match result {
            Ok(()) => 0,
            Err(error) => crate::report(error.as_ref()),
        };
        console.restore()?;
        if status != 0 {
            crate::adapter::recover();
        }
        crate::spans::retain_checked_sources(&[])?;
        incan_platform_clock::release_free_heap();
        writeln!(stdout(), "{status}")?;
        stdout().flush()?;
    }
    Ok(())
}

/// Separate the granted session from the options that follow it.
fn native_session(options: &[String]) -> std::io::Result<(Option<PathBuf>, &[String])> {
    if let [first, rest @ ..] = options
        && let Some(directory) = first.strip_prefix("--native-session=")
    {
        return Ok((Some(std::fs::canonicalize(directory)?), rest));
    }
    Ok((None, options))
}

/// Validate the handoff's own sysroot or require it to match the worker's already authenticated identity.
fn compile_packet(
    path: &Path,
    worker: Option<crate::frontend::CheckedWorker<'_>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let _reading = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::read_rustc_handoff",
    )
    .entered();
    let encoded = std::fs::read(path)?;
    if !encoded.starts_with(crate::frontend::POSITIONED_NATIVE_HANDOFF) {
        return Err("unsupported checked native handoff format".into());
    }
    if worker.is_none() && path.with_extension("rustc-macro-reach").exists() {
        return Err("this native handoff requires its selected macro compiler process".into());
    }
    crate::frontend::compile_positioned_handoff(path, encoded, worker)
}

/// Use the worker's dependency report destination when the foreground already selected one.
pub(crate) fn apply_worker_link_options(args: &mut Vec<String>, options: &[String]) {
    const DARWIN_LINK_REPORT: &str = "-Clink-arg=-Wl,-dependency_info,";
    if options.iter().any(|option| option.starts_with(DARWIN_LINK_REPORT)) {
        args.retain(|option| !option.starts_with(DARWIN_LINK_REPORT));
    }
    args.extend_from_slice(options);
}

/// Admit the owner-staged carriers and remap native linking to this governed exchange. The published store is placed
/// below the exchange's `cache/objects` at its mirror place (`incan_platform_clock::mirror_relative`), the place Oven's
/// `link_object_mirror` gives it, so a drive path has a place there as a Unix path does; a store that has none is the
/// link's error. Where `target` links through the stable linker, the link is sent through it with the admitted objects
/// and the first selected link tool as its native linker (the C driver on Linux, `link.exe` or `rust-lld` on Windows);
/// Darwin's linker arguments come from the ordinary native linkage, so only the admitted objects are added here.
pub(crate) fn place_governed_link(
    inputs: &Path,
    outputs: &Path,
    target: &str,
    shared_store: &mut Option<PathBuf>,
    installed: &mut crate::native_shared::InstalledNative,
    rustc_args: &mut Vec<String>,
) -> Result<Option<Vec<(String, PathBuf)>>, Box<dyn std::error::Error>> {
    let Some(published) = shared_store.take() else {
        return Ok(None);
    };
    let encoded = std::fs::read(inputs.join("native-carriers.crumb"))?;
    let admitted = incan_semantics_core::incan_call!(internal_models::decode_admitted_carriers(&encoded))?;
    let admitted = wire::native_bindings(admitted.bindings);
    installed.store = None;
    let placed = outputs
        .join("cache/objects")
        .join(incan_platform_clock::mirror_relative(&published)?);
    *shared_store = Some(placed.clone());
    rustc_args.extend(governed_link_arguments(
        target,
        &inputs.join("objects"),
        &placed,
        installed.tools.first().map(PathBuf::as_path),
    )?);
    Ok(Some(admitted))
}

/// The rustc arguments of a governed link for `target`: the admitted objects wherever the stable linker runs, and on
/// Linux and Windows the stable linker itself with `native` after it and `store` as its store. A target without a
/// development link gets none.
fn governed_link_arguments(
    target: &str,
    objects: &Path,
    store: &Path,
    native: Option<&Path>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    use crate::adapter::development_link::LinkRoute;
    let Some(route) = LinkRoute::of(target) else {
        return Ok(Vec::new());
    };
    let mut arguments = vec![format!(
        "-Clink-arg={}{}",
        crate::adapter::stable_link::ADMITTED_OBJECTS_ARGUMENT,
        objects.display(),
    )];
    if route != LinkRoute::Darwin {
        let linker = crate::adapter::development_linker()?;
        arguments.extend(route.arguments(&linker, native, store)?);
    }
    Ok(arguments)
}

#[cfg(test)]
#[path = "rustc_process_tests.rs"]
mod tests;
