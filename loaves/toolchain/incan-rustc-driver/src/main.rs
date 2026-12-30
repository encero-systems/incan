//! The pinned native driver: compiles Incan units and Rust units through the pinned rustc.
#![feature(rustc_private)]
#![deny(clippy::unwrap_used, clippy::expect_used)]
extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_codegen_ssa;
extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_errors;
extern crate rustc_expand;
extern crate rustc_feature;
extern crate rustc_hir;
extern crate rustc_index;
extern crate rustc_infer;
extern crate rustc_interface;
extern crate rustc_lexer;
extern crate rustc_metadata;
extern crate rustc_middle;
extern crate rustc_parse;
extern crate rustc_serialize;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_symbol_mangling;
extern crate rustc_target;
extern crate rustc_trait_selection;
extern crate thin_vec;

mod adapter;
mod ast_build;
mod bodies;
mod byte_lengths;
mod callable_bridges;
mod callees;
mod captured_generators;
mod checked_body_counts;
mod checked_json;
mod cloneable_closures;
mod closures;
mod codegraph;
mod command_diagnostics;
mod command_format;
mod comparison_bridges;
#[cfg(unix)]
mod compiler_record_service;
mod compiler_records;
mod console;
mod coroutines;
mod cross_target;
mod declarations;
mod dependency_report;
mod derived_display;
mod editor_query;
mod error;
mod fallible_bridges;
mod field_metadata;
mod foreign;
mod formatting;
mod frontend;
mod frozen_values;
mod futures;
mod generic_enums;
mod generic_layouts;
mod generic_loans;
mod identity;
mod library_exports;
mod library_native_reuse;
mod lowered_call_check;
mod memory_readings;
mod model_debug;
mod model_emit;
mod native_attributes;
mod native_callable_traits;
mod native_crates;
mod native_declarations;
mod native_loans;
mod native_macro_reach;
mod native_plan_report;
mod native_requirements;
mod native_search;
mod native_shared;
mod native_signatures;
mod native_timing;
mod native_trait_bridges;
mod open_methods;
mod open_traits;
mod owner_scope;
mod panic_hooks;
mod plan;
mod program_entries;
mod retained_result_loans;
mod rust_caller;
mod rust_caller_blocking;
mod rust_caller_callback;
mod rust_caller_defaults;
mod rust_caller_demand;
mod rust_caller_open;
mod rust_caller_references;
mod rust_caller_result;
mod rust_caller_standard;
mod rust_caller_traits;
mod rust_caller_type_records;
mod rust_codegraph;
mod rust_facts;
mod rust_graph_bodies;
mod rust_graph_records;
mod rust_imports;
mod rust_record_export;
mod rust_source_reach;
mod rust_source_scope;
mod rustc_process;
mod shape_metadata;
mod shared_callables;
mod signature_lifetimes;
mod spans;
#[cfg(windows)]
mod standard_handles;
mod static_native_names;
mod statics;
mod terminators;
mod test_batch;
mod test_cases;
mod test_conftest;
mod test_entries;
mod test_groups;
#[cfg(all(test, windows))]
mod test_junction;
mod test_planning;
mod test_unit;
mod types;
mod union_debug;
mod validation;
mod value_enum_serde;
mod values;
#[cfg(unix)]
mod worker;
mod zip_carriers;

use std::path::Path;

use command_diagnostics::DiagnosticOutputFormat;
use incan_driver::unit::UnitDescription;

/// The receipt `--check --certify PATH` writes when unchanged inputs reproduce the check's exact report.
const CHECK_CERTIFICATE: &str = "incan.compiler-check/1\n";

const USAGE: &str = "usage: incan-rustc-driver --unit UNIT CRATE OUTPUT SYSROOT [--certify PATH] [OPTIONS] | --rustc-handoff PATH [--watch-caller] | \
                     --source-interface UNIT SYSROOT DIRECTORY [OPTIONS] | --source-metadata-report MANIFEST | --dependencies UNIT SYSROOT [OPTIONS] | --compiler-records INSTALLED OUTPUT | --library-body-report MANIFEST DECLARATION | \
                     --check UNIT SYSROOT [--format text|json] [--certify PATH] [--checked-bodies PATH | --checked-body-counts PATH] [--editor-document [--document-module PATH]] [--entry-module PATH | --source-module PATH] [--captured-sources DIRECTORY] [OPTIONS] | --explain CODE | --fmt UNIT PATH [--check] | --source-files PATH | --rust-imports UNIT [--source-graph] | --emit-model PATH MODEL incan|json [LABEL] | --editor-loaves UNIT OUTPUT | --codegraph UNIT SYSROOT OUTPUT [INTERFACE] | --read-codegraph GRAPH ROOT GROUP [PROJECTION] | --read-codegraph-origins GRAPH... | --codegraph-store-rows GRAPH | --read-codegraph-store-rows INPUT ROOT [PROJECTION] | --rust-codegraph OUTPUT ROOT RUSTC_ARGS... | --rust-compile-codegraph OUTPUT ROOT RUSTC_ARGS... | --rust-abi SYSROOT OUTPUT CRATE... [--target TRIPLE] [--extern CRATE=RLIB] [--search DIR] [--timings] | --rust-library-records SYSROOT DIRECTORY CRATE... | --resident SOCKET GENERATION READY HOME | --identity SYSROOT | --unit-schema\n\
                     OPTIONS: --rustc-arg ARG, --library, --no-codegraph, --inspection, --shared-native DIR, --toolchain-root DIR, --bakery-root DIR, --graph-body-records PATH, --graph-body-output PATH (native artifacts and ABI caches come from UNIT)";

/// Compile an Incan unit (`--unit`, or serially from a `--resident` worker, with rustc in a fresh driver process that
/// reads the unit's handoff, `--rustc-handoff`) or check one (`--check`), each from the
/// unit description Oven wrote, publish a checking-only source interface (`--source-interface`), report a unit's
/// settled dependency closure (`--dependencies`), write Rust facts (`--rust-abi`, `--rust-library-records`), format
/// source with the unit's vocabulary (`--fmt`), discover authored files (`--source-files`), explain a stable diagnostic
/// (`--explain`), or export and read checked graphs (`--codegraph`, `--read-codegraph`, `--read-codegraph-origins`,
/// `--codegraph-store-rows`, `--read-codegraph-store-rows`, `--rust-codegraph` and `--rust-compile-codegraph`), or
/// write the editor's Loaf index (`--editor-loaves`).
///
/// The shared opt-in invocation sink is initialized before dispatch; disabled tracing uses the ordinary logging filter.
/// A command that fails prints its error as [`report`] does and exits with that status.
fn main() -> std::process::ExitCode {
    match command() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => std::process::ExitCode::from(report(error.as_ref())),
    }
}

/// Dispatch the command the first argument names.
fn command() -> Result<(), Box<dyn std::error::Error>> {
    incan_frontend::library_manifest::capabilities::install_codec(
        |value| {
            internal_models::encode_compiler_contributors(&internal_models::CompilerContributors {
                profile: value.profile,
                scope: value.scope,
                vocabulary: value.vocabulary,
                operations: value.operations,
            })
        },
        |bytes| {
            let facts = internal_models::decode_compiler_contributors(&bytes.to_vec())?;
            Ok(incan_frontend::library_manifest::capabilities::Contributors {
                profile: facts.profile,
                scope: facts.scope,
                vocabulary: facts.vocabulary,
                operations: facts.operations,
            })
        },
    );
    incan_frontend::loaf_index::install_directory_reader(|path, top, seal, prefixes, member, ordinary, maximum| {
        let answer = incan_worker_host_native::read_directory(
            path,
            top,
            seal,
            prefixes,
            member,
            ordinary,
            i64::try_from(maximum).map_err(|error| {
                format!("directory read limit {maximum} does not fit a signed 64-bit count: {error}")
            })?,
        )?;
        Ok((
            answer
                .members
                .into_iter()
                .map(|member| (member.key, member.revision))
                .collect(),
            usize::try_from(answer.checked_bytes).map_err(|error| {
                format!(
                    "checked directory byte count {} does not fit a size: {error}",
                    answer.checked_bytes
                )
            })?,
        ))
    });
    incan_driver::invocation_trace::initialize()?;
    let args = adapter::stable_link::received(std::env::args().skip(1).collect())?;
    if args
        .iter()
        .any(|argument| argument.starts_with(adapter::stable_link::STORE_ARGUMENT))
    {
        return exit_with(adapter::stable_link::run(&args)?);
    }
    match args.first().map(String::as_str) {
        #[cfg(unix)]
        Some("--resident") => worker::serve(&args[1..]),
        Some("--test-plan") => test_planning::request(&args[1..]),
        Some("--unit") => frontend::compile(&args[1..]),
        Some("--rustc-handoff") => rustc_process::serve(&args[1..]),
        Some("--select-native-carriers") => native_shared::governed::select(&args[1..]),
        Some("--produce-native-carrier") => native_shared::governed::carrier(&args[1..], false),
        Some("--publish-native-carrier") => native_shared::governed::carrier(&args[1..], true),
        Some("--rustc-handoff-worker") => rustc_process::serve_worker(&args[1..]),
        Some("--source-interface") => frontend::source_interface(&args[1..]),
        Some("--source-metadata-report") => frontend::source_metadata_report(&args[1..]),
        Some("--dependencies") => frontend::dependency_report(&args[1..]),
        Some("--compiler-records") => compiler_records::export(&args[1..]),
        Some("--library-registry") => compiler_records::registry(&args[1..]),
        Some("--library-facts") => compiler_records::facts(&args[1..]),
        Some("--library-body-report") => compiler_records::body_report(&args[1..]),
        Some("--library-forms") => compiler_records::library_forms(&args[1..]),
        Some("--check") => exit_with(check(&args[1..], false)?),
        Some("--check-ranked-reader") => frontend::check_ranked_reader(&args[1..]),
        Some("--explain") => exit_with(command_diagnostics::explain(&args[1..])?),
        Some("--fmt") => exit_with(format(&args[1..])?),
        Some("--source-files") => exit_with(source_files(&args[1..])?),
        Some("--codegraph") => codegraph::incan(&args[1..]),
        Some("--read-codegraph") => codegraph::read(&args[1..]),
        Some("--read-codegraph-origins") => codegraph::read_origins(&args[1..]),
        Some("--reencode-codegraph") => codegraph::reencode(&args[1..]),
        Some("--codegraph-store-rows") => codegraph::store_rows(&args[1..]),
        Some("--read-codegraph-store-rows") => codegraph::read_store_rows(&args[1..]),
        Some("--rust-codegraph") => rust_codegraph::export(&args[1..]),
        Some("--rust-caller-references") => rust_caller::references(&args[1..]),
        Some("--rust-caller-exports") => rust_caller::exports(&args[1..]),
        Some("--rust-caller-eligibility") => rust_caller::eligibility(&args[1..]),
        Some("--rust-caller-open-demand") => rust_caller_demand::inventory(&args[1..]),
        Some("--rust-caller-standard") => rust_caller_standard::projection(&args[1..]),
        Some("--rust-compile-codegraph") => rust_codegraph::compile(&args[1..]),
        Some("--rust-scoped") => rust_codegraph::compile_scoped(&args[1..]),
        Some("--rust-abi") => rust_facts_output(&args[1..], RustFactsOutput::Cache),
        Some("--rust-library-records") => rust_facts_output(&args[1..], RustFactsOutput::LibraryRecords),
        Some("--rust-imports") => rust_imports::export(&args[1..], false),
        Some("--prepare-rust-records") => rust_record_export::prepare(&args[1..]),
        Some("--rust-record-demand") => rust_record_export::demand(&args[1..]),
        Some("--emit-model") => model_emit::emit(&args[1..]),
        Some("--editor-loaves") => editor_loaves(&args[1..]),
        Some("--identity") => verify_sysroot(&args[1..]),
        Some("--unit-schema") => unit_schema(&args[1..]),
        _ => Err(USAGE.into()),
    }
}

/// Print the unit schema this compiler reads, named by its newest field, which a relink records in the manifest of the
/// toolchain it installs this compiler into.
fn unit_schema(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if !arguments.is_empty() {
        return Err(USAGE.into());
    }
    println!("{}", internal_models_native::unit_schema());
    Ok(())
}

/// Write the editor's Loaf index, or the selected compiled callable's signature, to OUTPUT.
fn editor_loaves(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (unit, output, selection) = match arguments {
        [unit, output] => (unit, output, None),
        [unit, output, library, module, name] => (unit, output, Some((library, module, name))),
        _ => return Err(USAGE.into()),
    };
    let unit = UnitDescription::read(Path::new(unit)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    let bytes = if let Some((library, module, name)) = selection {
        let module = module
            .split('.')
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let signature = incan_driver::check::editor_callable_signature(&unit, library, &module, name)
            .map_err(|error| error.message)?;
        incan_semantics_core::incan_call!(internal_models::encode_editor_signature(
            &internal_models::EditorSignature { signature }
        ))?
    } else {
        let loaves = incan_driver::check::editor_loaves(&unit).map_err(|error| error.message)?;
        editor_query::encode(loaves)?
    };
    std::fs::write(output, bytes)?;
    Ok(())
}

/// Verify the sysroot's compiler identity and print its host target. An explicit installer query also returns the
/// requested admission profiles. Each response verifies the relocated toolchain without compiling a unit.
fn verify_sysroot(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let reply = identity_reply(arguments, |sysroot| {
        identity::verify(sysroot).map(|verified| verified.target)
    })?;
    print!("{reply}");
    Ok(())
}

/// Select the existing identity response only after the supplied sysroot has passed verification.
fn identity_reply(
    arguments: &[String],
    verify: impl FnOnce(&Path) -> Result<String, identity::IdentityError>,
) -> Result<String, Box<dyn std::error::Error>> {
    const PLAN_ONLY: &str = "incan.driver-capabilities/1";
    const WITH_LIBRARY_LOCAL: &str = "incan.driver-capabilities/2";
    const WITH_PROVIDER_COUNT: &str = "incan.driver-capabilities/3";
    const WITH_PAGED_PLAN_SELECTION: &str = "incan.driver-capabilities/4";
    const WITH_NATIVE_LIBRARY_REUSE: &str = "incan.driver-capabilities/5";
    const PLAN_PROFILE: &str = "incan.plan-module-selection-sha256/1";
    const LIBRARY_LOCAL_PROFILE: &str = "incan.library-local-compiled-body-rows/1";
    let (sysroot, protocol) = match arguments {
        [sysroot] => (sysroot, None),
        [sysroot, option, protocol]
            if option == "--capabilities"
                && matches!(
                    protocol.as_str(),
                    PLAN_ONLY
                        | WITH_LIBRARY_LOCAL
                        | WITH_PROVIDER_COUNT
                        | WITH_PAGED_PLAN_SELECTION
                        | WITH_NATIVE_LIBRARY_REUSE
                ) =>
        {
            (sysroot, Some(protocol.as_str()))
        }
        _ => return Err("usage: incan-rustc-driver --identity SYSROOT".into()),
    };
    let target = verify(Path::new(sysroot))?;
    match protocol {
        Some(
            protocol @ (WITH_LIBRARY_LOCAL
            | WITH_PROVIDER_COUNT
            | WITH_PAGED_PLAN_SELECTION
            | WITH_NATIVE_LIBRARY_REUSE),
        ) => {
            let checker = internal_models_native::checker_records::CHECKER_PROFILE;
            let mut reply = format!("{protocol}\n{target}\n{PLAN_PROFILE}\n{LIBRARY_LOCAL_PROFILE}\n{checker}\n");
            if matches!(
                protocol,
                WITH_PROVIDER_COUNT | WITH_PAGED_PLAN_SELECTION | WITH_NATIVE_LIBRARY_REUSE
            ) {
                reply.push_str(&internal_models::provider_body_count_profile());
                reply.push('\n');
            }
            Ok(reply)
        }
        Some(_) => Ok(format!("{PLAN_ONLY}\n{target}\n{PLAN_PROFILE}\n")),
        None => Ok(format!("{target}\n")),
    }
}

#[cfg(test)]
mod identity_reply_tests {
    use super::{identity, identity_reply};
    use std::path::Path;

    /// The exact capability protocol belongs only to an explicitly requested, verified sysroot.
    #[test]
    fn verified_identity_emits_the_requested_plan_selection_profile() -> Result<(), Box<dyn std::error::Error>> {
        let checker_profile = internal_models_native::CHECKER_PROFILE;
        let arguments = ["/verified/sysroot", "--capabilities", "incan.driver-capabilities/1"].map(str::to_owned);
        let verify = |path: &Path| {
            assert_eq!(path, Path::new("/verified/sysroot"));
            Ok("aarch64-apple-darwin".into())
        };
        assert_eq!(identity_reply(&arguments[..1], verify)?, "aarch64-apple-darwin\n");
        assert_eq!(
            identity_reply(&arguments, verify)
                .as_deref()
                .unwrap_or("rejected capability request"),
            "incan.driver-capabilities/1\naarch64-apple-darwin\nincan.plan-module-selection-sha256/1\n"
        );
        let modern = [
            arguments[0].clone(),
            arguments[1].clone(),
            "incan.driver-capabilities/2".into(),
        ];
        assert_eq!(
            identity_reply(&modern, verify)
                .as_deref()
                .unwrap_or("rejected capability request"),
            format!(
                concat!(
                    "incan.driver-capabilities/2\naarch64-apple-darwin\n",
                    "incan.plan-module-selection-sha256/1\n",
                    "incan.library-local-compiled-body-rows/1\n",
                    "{}\n"
                ),
                checker_profile
            )
        );
        let [sysroot, capability, _] = arguments;
        let counted = [
            sysroot.clone(),
            capability.clone(),
            "incan.driver-capabilities/3".into(),
        ];
        assert_eq!(
            identity_reply(&counted, verify)
                .as_deref()
                .unwrap_or("rejected capability request"),
            format!(
                concat!(
                    "incan.driver-capabilities/3\naarch64-apple-darwin\n",
                    "incan.plan-module-selection-sha256/1\n",
                    "incan.library-local-compiled-body-rows/1\n",
                    "{}\n",
                    "incan.checked-body-counts/2\n"
                ),
                checker_profile
            )
        );
        let paged = [
            sysroot.clone(),
            capability.clone(),
            "incan.driver-capabilities/4".into(),
        ];
        assert_eq!(
            identity_reply(&paged, verify)?,
            format!(
                concat!(
                    "incan.driver-capabilities/4\naarch64-apple-darwin\n",
                    "incan.plan-module-selection-sha256/1\n",
                    "incan.library-local-compiled-body-rows/1\n",
                    "{}\n",
                    "incan.checked-body-counts/2\n"
                ),
                checker_profile
            )
        );
        let native_reuse = [
            sysroot.clone(),
            capability.clone(),
            "incan.driver-capabilities/5".into(),
        ];
        assert_eq!(
            identity_reply(&native_reuse, verify)?,
            format!(
                concat!(
                    "incan.driver-capabilities/5\naarch64-apple-darwin\n",
                    "incan.plan-module-selection-sha256/1\n",
                    "incan.library-local-compiled-body-rows/1\n",
                    "{}\n",
                    "incan.checked-body-counts/2\n"
                ),
                checker_profile
            )
        );
        let unknown = [sysroot, capability, "incan.driver-capabilities/6".into()];
        let verified = std::cell::Cell::new(false);
        let malformed = identity_reply(&unknown, |_| {
            verified.set(true);
            Err(identity::IdentityError::Mismatch(
                "a malformed request reached verification".into(),
            ))
        });
        assert!(malformed.is_err());
        assert!(!verified.get(), "a malformed request reached verification");
        let refused = identity_reply(
            &[
                unknown[0].clone(),
                unknown[1].clone(),
                "incan.driver-capabilities/1".into(),
            ],
            |_| Err(identity::IdentityError::Mismatch("foreign sysroot".into())),
        );
        assert!(refused.is_err());
        Ok(())
    }
}

/// End the process with a command's nonzero status; status zero returns, so `main` completes normally.
fn exit_with(code: i32) -> Result<(), Box<dyn std::error::Error>> {
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// Print a failed command's message to stderr and return its status; a command that succeeded has status zero.
fn status_of<T>(result: incan_driver::error::CliResult<T>) -> i32 {
    match result {
        Ok(_) => 0,
        Err(error) => {
            print_failure(&error.message);
            error.exit_code.0
        }
    }
}

/// Print an error a command returned and give the status it exits with. A refusal reads exactly as `--check` prints
/// it, never as a quoted, escaped debug string; the short-lived command and the resident worker share this.
pub(crate) fn report(error: &dyn std::error::Error) -> u8 {
    print_failure(&error.to_string());
    1
}

/// Print a failure's message to stderr as it reads, with a final newline; an empty message prints nothing.
fn print_failure(message: &str) {
    if !message.is_empty() {
        eprintln!("{message}");
    }
}

/// Write the authored Incan sources under one path as a typed path list, the files a formatting run selects, and return
/// status zero. A short-lived process and the resident worker share this exact path.
pub(crate) fn source_files(arguments: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err(USAGE.into());
    };
    let path = std::path::absolute(path)?;
    let files = command_format::source_files(&path).map_err(|error| error.message)?;
    use std::io::Write;
    let paths = files
        .iter()
        .map(|path| rust_imports::source_path(path))
        .collect::<Result<_, _>>()?;
    std::io::stdout().write_all(&internal_models::encode_source_files(&internal_models::SourceFiles {
        paths,
    })?)?;
    Ok(0)
}

/// Format a source through the compiler's command function using the unit vocabulary supplied by Oven, and return
/// the command's status. A short-lived process and the resident worker share this exact path.
pub(crate) fn format(arguments: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    let [unit_path, source, options @ ..] = arguments else {
        return Err("usage: incan-rustc-driver --fmt UNIT PATH [--check]".into());
    };
    let check = match options {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => return Err("usage: incan-rustc-driver --fmt UNIT PATH [--check]".into()),
    };
    let unit = UnitDescription::read(Path::new(unit_path)).map_err(|error| error.message)?;
    let formatted = command_format::format_files(source, &unit, check);
    Ok(status_of(formatted))
}

/// Select the requested publication of a single rustc extraction.
enum RustFactsOutput {
    /// One fact set for a native fact request, published at the output's `.incnlib`.
    Cache,
    /// One compiled library record set per defining crate.
    LibraryRecords,
}

/// Extract the named Rust crates once and publish the requested representation of their checked declarations.
fn rust_facts_output(arguments: &[String], mode: RustFactsOutput) -> Result<(), Box<dyn std::error::Error>> {
    let [sysroot, output, rest @ ..] = arguments else {
        return Err(USAGE.into());
    };
    let mut crates = std::collections::BTreeSet::new();
    let mut externs = Vec::new();
    let mut search = Vec::new();
    let mut target = None;
    let mut timed = false;
    let mut remaining = rest.iter();
    while let Some(argument) = remaining.next() {
        match argument.as_str() {
            "--target" => target = Some(remaining.next().ok_or(USAGE)?.as_str()),
            "--extern" => {
                let value = remaining.next().ok_or(USAGE)?;
                let (name, path) = value.split_once('=').ok_or("--extern takes CRATE=RLIB")?;
                externs.push((name.to_owned(), std::path::PathBuf::from(path)));
            }
            "--search" => search.push(std::path::PathBuf::from(remaining.next().ok_or(USAGE)?)),
            "--timings" => timed = true,
            name => {
                crates.insert(name.to_owned());
            }
        }
    }
    let published = matches!(&mode, RustFactsOutput::LibraryRecords).then(|| crates.clone());
    let (facts, timings) = rust_facts::extract_profiled(
        rust_facts::RustFactsRequest {
            sysroot: Path::new(sysroot),
            target,
            externs: &externs,
            search: &search,
            scope: rust_facts::RustFactsScope::Crates(crates),
        },
        timed,
    )?;
    let started = timed.then(std::time::Instant::now);
    let write = match published {
        None => {
            let write = timed.then(std::time::Instant::now);
            incan_frontend::library_manifest::write_rust_fact_set(
                Path::new(output),
                crate::rust_record_export::EXTRACTION_SET,
                &facts,
            )?;
            write
        }
        Some(crates) => {
            incan_frontend::library_manifest::write_rust_library_records(Path::new(output), &crates, &facts)?;
            None
        }
    };
    if let (Some(timings), Some(started), Some(write)) = (timings, started, write) {
        eprintln!(
            "Rust ABI seconds\trustc_load={:.6}\tlookup={:.6}\tdeclarations={:.6}\tencode={:.6}\twrite={:.6}",
            timings.rustc_load.as_secs_f64(),
            timings.lookup.as_secs_f64(),
            timings.declarations.as_secs_f64(),
            (write - started).as_secs_f64(),
            write.elapsed().as_secs_f64(),
        );
    }
    Ok(())
}

/// The check's `incan.checked-bodies/1` report, with `decoded`: how many of the pages it restored from it decoded
/// itself rather than found decoded by an earlier check in this process.
fn checked_bodies_report(
    bodies: &incan_driver::check::CheckedBodies,
    decoded: usize,
) -> Result<String, incan_driver::error::CliError> {
    let failure = |error: serde_json::Error| incan_driver::error::CliError::failure(error.to_string());
    let mut report: serde_json::Value = serde_json::from_str(&bodies.to_json()?).map_err(failure)?;
    report["decoded"] = serde_json::json!(decoded);
    serde_json::to_string(&report).map_err(failure)
}

/// Check one unit and return the check's status; the report goes to stdout, a refusal's message to stderr. The
/// unit's crates and their ABI caches supply its Rust facts, as for `--unit`. A short-lived process and the resident
/// worker share this exact path.
///
/// With `--certify PATH`, a report that unchanged inputs reproduce exactly (a pass, or a refusal by source
/// diagnostics) also writes the check receipt there, which lets Oven replay it; any other outcome writes none.
///
/// A check reuses the `--graph-body-records` it is given exactly as a build does. With `--checked-bodies PATH` it
/// writes there which top-level function bodies it restored from them and which it checked afresh.
///
/// With `--editor-document`, which needs `--format json`, the report also carries the editor document of the unit's
/// root module (`incan.editor-document/1`), or with `--document-module PATH` of that module of the unit, as an editor
/// opened it in a library the check checks whole.
///
/// With `--captured-sources DIRECTORY`, every module the capture read is checked from the bytes the engine staged
/// there, as a build reads them, so the report and its receipt describe the captured bytes; a module without a staged
/// copy is read from disk.
///
/// With `--entry-module PATH`, a module of the unit, the check reports and fails only on diagnostics in the modules
/// that entry reaches, and refuses an entry without `main` as the build of that program does; every module is checked.
/// `--source-module PATH` selects the same reach without requiring a program entry.
///
/// With `--graph-body-output PATH`, or with an entry module, the check is the build's checking, stopped before
/// lowering: it publishes the checked output there, a library's included, and reports in the requested format with
/// the body report the options ask for.
///
/// With `--mixed-rust-request PATH`, the unit's own Rust crate as `--unit` takes it, the check is the build's too: the
/// crate's signatures come from the rustc session both languages share, and its bodies are analyzed there.
pub(crate) fn check(arguments: &[String], resident: bool) -> Result<i32, Box<dyn std::error::Error>> {
    native_timing::observe_frontend(false);
    let [path, sysroot, rest @ ..] = arguments else {
        return Err(USAGE.into());
    };
    let (format, rest) = match rest {
        [flag, format, rest @ ..] if flag == "--format" => match format.as_str() {
            "text" => (DiagnosticOutputFormat::Text, rest),
            "json" => (DiagnosticOutputFormat::Json, rest),
            _ => return Err(USAGE.into()),
        },
        rest => (DiagnosticOutputFormat::Text, rest),
    };
    let (certificate, options) = certified_options(rest);
    let (bodies_report, options) = match options {
        [flag, report, options @ ..] if flag == "--checked-bodies" || flag == "--checked-body-counts" => {
            (Some((Path::new(report), flag == "--checked-body-counts")), options)
        }
        options => (None, options),
    };
    let (editor_document, options) = match options {
        [flag, options @ ..] if flag == "--editor-document" => (true, options),
        options => (false, options),
    };
    if editor_document && format != DiagnosticOutputFormat::Json {
        return Err("the editor document travels in the JSON check report; pass --format json".into());
    }
    let (document_module, options) = match options {
        [flag, module, options @ ..] if flag == "--document-module" => {
            (Some(std::path::PathBuf::from(module)), options)
        }
        options => (None, options),
    };
    if document_module.is_some() && !editor_document {
        return Err("--document-module names the module of the editor document; pass --editor-document".into());
    }
    let (entry, options) = match options {
        [flag, entry, options @ ..] if flag == "--entry-module" => (
            Some(frontend::check_observation::CheckSelection::Program(entry.into())),
            options,
        ),
        [flag, entry, options @ ..] if flag == "--source-module" => (
            Some(frontend::check_observation::CheckSelection::Module(entry.into())),
            options,
        ),
        options => (None, options),
    };
    let (captured_sources, options) = incan_driver::sources::captured_source_options(options)?;
    let mut unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    unit.captured_sources = captured_sources.map(Path::to_path_buf);
    let dependencies = frontend::dependencies_with_check_products(&unit, options, true)?;
    if dependencies.requests_graph_body_output() || dependencies.mixes_rust() || entry.is_some() {
        let decoded_before = frontend::decoded_pages::decodes();
        let (report, bodies) = frontend::check_through_build(
            unit,
            dependencies,
            Path::new(sysroot),
            resident,
            entry,
            editor_document,
            document_module,
        )?;
        let decoded = frontend::decoded_pages::decodes() - decoded_before;
        if let Some((path, counts_only)) = bodies_report {
            write_checked_bodies(path, counts_only, &bodies, decoded)?;
        }
        let reproducible = report.reproducible;
        let status = status_of(command_diagnostics::render_check_report(report, format));
        if reproducible {
            certify_check(certificate);
        }
        return Ok(status);
    }
    let rust = dependencies.rust_facts();
    let decoded_before = frontend::decoded_pages::decodes();
    let checked =
        incan_driver::check::check_unit_with_document(&unit, &rust, dependencies.graph_body_records(), editor_document);
    let decoded = frontend::decoded_pages::decodes() - decoded_before;
    let checked = checked.and_then(|(output, bodies)| {
        if let Some((report, counts_only)) = bodies_report {
            write_checked_bodies(report, counts_only, &bodies, decoded)?;
        }
        Ok(output)
    });
    let reproducible = checked.as_ref().is_ok_and(|report| report.reproducible);
    let status = status_of(checked.and_then(|report| command_diagnostics::render_check_report(report, format)));
    if reproducible {
        certify_check(certificate);
    }
    Ok(status)
}

/// Write a check's body report to `report`: the counts sidecar with `counts_only`, else the `incan.checked-bodies/1`
/// report; `decoded` is how many restored pages the check decoded itself. Refuses a report it cannot encode or write.
fn write_checked_bodies(
    report: &Path,
    counts_only: bool,
    bodies: &incan_driver::check::CheckedBodies,
    decoded: usize,
) -> incan_driver::error::CliResult<()> {
    let bytes = if counts_only {
        checked_body_counts::encode(bodies, decoded)?
    } else {
        checked_bodies_report(bodies, decoded)?.into_bytes()
    };
    std::fs::write(report, bytes)
        .map_err(|error| incan_driver::error::CliError::failure(format!("cannot write {}: {error}", report.display())))
}

/// Write a reproducible check receipt if requested, leaving the result valid when the receipt cannot be written.
fn certify_check(certificate: Option<&Path>) {
    if let Some(certificate) = certificate {
        // A receipt that cannot be written only means the next unchanged check runs again.
        let _ = std::fs::write(certificate, CHECK_CERTIFICATE);
    }
}

/// Split a leading `--certify PATH` from a command's native options. The path is where `--check` and `--unit` write
/// their receipt when unchanged inputs reproduce the outcome exactly; the remaining options are returned as they are.
pub(crate) fn certified_options(options: &[String]) -> (Option<&Path>, &[String]) {
    match options {
        [flag, certificate, options @ ..] if flag == "--certify" => (Some(Path::new(certificate)), options),
        options => (None, options),
    }
}

#[cfg(test)]
mod editor_document_option_tests {
    /// The editor document travels only in the JSON check report: a text check refuses the flag before it reads its
    /// unit.
    #[test]
    fn the_editor_document_needs_the_json_report() {
        let arguments = ["missing.unit", "sysroot", "--editor-document"].map(str::to_owned);
        let refused = super::check(&arguments, false)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(refused.contains("--format json"), "{refused}");
    }
}
