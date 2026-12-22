//! Opt-in native-plan and monomorphization measurements for one completed analysis.

use crate::plan::{CalleeKind, Function, Plan, TerminatorKind, Unwind};
use incan_mir_plan_native::FunctionSlot;
pub(crate) use incan_semantics_core::wire_digest::WireDigest as PlanDigest;
use rustc_middle::mir;
use rustc_middle::mono::MonoItem;
use rustc_middle::ty::{InstanceKind, ShimKind, TyCtxt};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io::{self, BufWriter};
use std::ops::Deref;
use std::path::PathBuf;

mod ordered;
use ordered::OrderedBodies;

/// One unique monomorphized symbol and every codegen unit that contains it.
struct MonoRecord {
    category: &'static str,
    definition: String,
    size_estimate: usize,
    codegen_units: Vec<String>,
}

/// The selected output and a compact report snapshot of the refined native input.
pub(crate) struct PlanReport {
    path: PathBuf,
    rows: String,
}

impl PlanReport {
    /// Keep a report snapshot only when requested, after metadata has settled every native declaration.
    pub(crate) fn capture(plan: &Plan, functions: &[FunctionSlot]) -> Option<Result<Self, String>> {
        let path = incan_driver::invocation_inputs::setting("INCAN_NATIVE_PLAN_REPORT")?;
        Some(Self::capture_from(
            path.into(),
            plan,
            functions.len(),
            |position| {
                (
                    functions[position].span.file.as_str(),
                    functions[position].name.as_str(),
                )
            },
            |position| Ok(&*functions[position]),
        ))
    }

    /// Gather a canonical native report from ordered executable readers. Each product is lent or reopened once.
    pub(crate) fn capture_from<'a, Body: Deref<Target = Function>>(
        path: PathBuf,
        plan: &Plan,
        count: usize,
        owner: impl Fn(usize) -> (&'a str, &'a str),
        read: impl Fn(usize) -> Result<Body, String>,
    ) -> Result<Self, String> {
        let mut rows = String::from("incan-native-plan-report\t2\n");
        let census = RefCell::new(PlanCensus::new(count));
        let bodies = OrderedBodies::new(count, read, &census);
        let encoded = whole_plan_digest(plan, &bodies);
        if let Some(refusal) = bodies.refusal.into_inner() {
            return Err(refusal);
        }
        let (bytes, sha256) = encoded?;
        writeln!(rows, "plan-postcard\tbytes\t{bytes}\tsha256\t{}", hex::encode(sha256)).map_err(format_error)?;
        census.into_inner().write(&mut rows, owner)?;
        Ok(Self { path, rows })
    }

    /// Append the native analysis of the same unit, using the cached monomorphization query codegen consumes.
    pub(crate) fn write(mut self, tcx: TyCtxt<'_>) -> Result<(), String> {
        write_monomorphization(tcx, &mut self.rows)?;
        self.finish("")
    }

    /// Publish the ordered rows, followed by any analysis lent by a completed native activation.
    pub(crate) fn finish(mut self, analysis: &str) -> Result<(), String> {
        self.rows.push_str(analysis);
        std::fs::write(&self.path, self.rows).map_err(|error| format!("cannot write native plan report: {error}"))
    }
}

/// The refusal for a report row that cannot be formatted, naming the report it belonged to.
fn format_error(error: std::fmt::Error) -> String {
    format!("cannot format the native plan report: {error}")
}

/// Hash every ordered input to the adapter without allocating a second encoded native plan.
fn whole_plan_digest(plan: &Plan, functions: &(impl Serialize + ?Sized)) -> Result<(usize, [u8; 32]), String> {
    let writer = postcard::to_io(
        &plan.serializable_with_functions(functions),
        BufWriter::with_capacity(64 * 1024, PlanDigest::new(io::sink())),
    )
    .map_err(|error| format!("cannot encode the native plan for its digest: {error}"))?;
    let digest = writer
        .into_inner()
        .map_err(|error| format!("cannot flush the native plan digest: {error}"))?;
    Ok(digest.finish())
}

/// Bind native library symbols to the compiled inputs, target and logical compiler options.
/// Emission requests select output and evidence destinations, so they are excluded from symbol identity.
pub(crate) fn library_metadata(
    target: &str,
    args: &mut [String],
    compiled_inputs: impl FnOnce() -> Result<[u8; 32], String>,
) -> Result<Option<usize>, String> {
    let Some(metadata) = args.iter().position(|arg| {
        arg.starts_with("-Cmetadata=incan-unit-") || arg.starts_with("-Cmetadata=incan-mixed-library-")
    }) else {
        return Ok(None);
    };
    let compiled_inputs = compiled_inputs()?;
    let options = args.iter().enumerate().filter_map(|(index, arg)| {
        let emission = arg == "--emit" || arg.starts_with("--emit=") || index > 0 && args[index - 1] == "--emit";
        if index == metadata || arg == "--remap-path-prefix" || emission {
            None
        } else {
            let follows_remap = index > 0 && args[index - 1] == "--remap-path-prefix";
            let remap = if follows_remap {
                Some(arg.as_str())
            } else {
                arg.strip_prefix("--remap-path-prefix=")
            };
            Some(
                remap
                    .and_then(|mapping| mapping.rsplit_once('='))
                    .map_or(arg.as_str(), |(_, dest)| dest),
            )
        }
    });
    let mut digest = Sha256::new();
    digest.update(compiled_inputs);
    for input in std::iter::once(target).chain(options) {
        digest.update(input.len().to_string());
        digest.update(b":");
        digest.update(input);
    }
    args[metadata] = format!("-Cmetadata=incan-library-plan-{}", hex::encode(digest.finalize()));
    Ok(Some(metadata))
}

#[cfg(test)]
mod digest_tests {
    use super::{Plan, library_metadata, whole_plan_digest};
    use std::path::Path;

    /// Path Loaf admission changes the remap source while code and the logical destination stay the same.
    #[test]
    fn library_metadata_uses_logical_remap_destinations() -> Result<(), String> {
        let target = "aarch64-apple-darwin";
        let mut metadata = Vec::new();
        for (root, mapping) in [
            ("/admitted/first", "/admitted/first=source"),
            ("/admitted/second", "/admitted/second=source"),
            ("/admitted/second", "/admitted/second=other"),
        ] {
            let file = format!("{root}/src/lib.incn");
            let span = incan_mir_plan_native::source_span(&file, 1, 1);
            let plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span);
            let mut args = vec![
                "-Cmetadata=incan-unit-input".to_owned(),
                "--remap-path-prefix".to_owned(),
                mapping.to_owned(),
            ];
            library_metadata(target, &mut args, || {
                incan_mir_plan_native::with_logical_span_paths(Path::new(root), || {
                    whole_plan_digest(&plan, &plan.functions).map(|(_, digest)| digest)
                })
            })?;
            metadata.push(args.remove(0));
        }
        assert_ne!(metadata[0], "-Cmetadata=incan-unit-input");
        assert_eq!(metadata[0], metadata[1]);
        assert_ne!(metadata[1], metadata[2]);
        library_metadata_ignores_emission_destinations()
    }

    /// A governed macro worker writes dependency evidence to its private exchange, not to a semantic input.
    fn library_metadata_ignores_emission_destinations() -> Result<(), String> {
        let metadata = |options: &[&str]| -> Result<String, String> {
            let mut args = vec!["-Cmetadata=incan-unit-input".to_owned()];
            args.extend(options.iter().map(|option| (*option).to_owned()));
            library_metadata("aarch64-apple-darwin", &mut args, || Ok([7; 32]))?;
            assert_eq!(&args[1..], options, "emission destinations must still reach rustc");
            Ok(args.remove(0))
        };
        let first = metadata(&["--emit=link,dep-info=/exchange/first/out/compile.d"])?;
        let second = metadata(&["--emit=link,dep-info=/exchange/second/out/compile.d"])?;
        assert_eq!(
            first, second,
            "worker evidence paths changed the native library identity"
        );
        assert_eq!(first, metadata(&[])?);
        assert_eq!(
            first,
            metadata(&["--emit", "link,dep-info=/exchange/third/out/compile.d"])?
        );
        assert_ne!(first, metadata(&["-Copt-level=1"])?);
        Ok(())
    }
}

#[cfg(test)]
mod checked_digest_tests {
    use super::{Function, Plan, PlanDigest, PlanReport, whole_plan_digest};
    use crate::plan::PlanType;
    use sha2::{Digest, Sha256};
    use std::cell::Cell;
    use std::io::Write;
    use std::path::PathBuf;

    /// The report covers the exact serialized plan, including the buffered tail and entry order.
    #[test]
    fn native_plan_digest_covers_exact_postcard_bytes() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("fixture.incn", 1, 1);
        let frame = Function::new(
            "first".into(),
            Vec::new(),
            PlanType::Unit,
            Vec::new(),
            Vec::new(),
            span.clone(),
        );
        let mut plan = Plan::new(Vec::new(), Vec::new(), vec![frame], Vec::new(), span);
        plan.programs = vec!["first".repeat(14_000), String::from("second")];
        let bytes = postcard::to_allocvec(&plan).map_err(|error| format!("cannot encode the test plan: {error}"))?;
        let expected: [u8; 32] = Sha256::digest(&bytes).into();
        assert_eq!(whole_plan_digest(&plan, &plan.functions)?, (bytes.len(), expected));
        let retained = plan.functions[0].clone();
        let digest = retained.positioned_digest()?;
        let frame = postcard::to_allocvec(&retained).map_err(|error| error.to_string())?;
        assert_eq!(*digest, <[u8; 32]>::from(Sha256::digest(&frame)));
        assert!(std::ptr::eq(digest, plan.functions[0].positioned_digest()?));
        plan.programs.swap(0, 1);
        assert_ne!(whole_plan_digest(&plan, &plan.functions)?, (bytes.len(), expected));
        plan.functions[0].make_mut().span.line += 1;
        assert_ne!(digest, plan.functions[0].positioned_digest()?);
        assert_eq!(retained.positioned_digest()?, digest);
        Ok(())
    }

    /// Reopen each independently published body once, preserving report bytes and a missing owner's refusal.
    #[test]
    fn native_plan_report_reads_ordered_body_products_once() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("fixture.incn", 1, 1);
        let function = |name: &str| {
            Function::new(
                name.into(),
                Vec::new(),
                PlanType::Unit,
                Vec::new(),
                Vec::new(),
                span.clone(),
            )
        };
        let mut plan = Plan::new(
            Vec::new(),
            Vec::new(),
            vec![function("second"), function("first")],
            Vec::new(),
            span,
        );
        let owner_slots = std::mem::take(&mut plan.functions);
        let owner = |position: usize| {
            (
                owner_slots[position].span.file.as_str(),
                owner_slots[position].name.as_str(),
            )
        };
        let loaned = PlanReport::capture_from(PathBuf::new(), &plan, owner_slots.len(), owner, |position| {
            Ok(&*owner_slots[position])
        })?;

        let bytes = owner_slots
            .iter()
            .map(postcard::to_allocvec)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|why| why.to_string())?;
        let next = Cell::new(0);
        let reopened = PlanReport::capture_from(PathBuf::new(), &plan, bytes.len(), owner, |position| {
            assert_eq!(position, next.get());
            next.set(position + 1);
            postcard::from_bytes::<incan_mir_plan_native::FunctionSlot>(&bytes[position]).map_err(|why| why.to_string())
        })?;
        assert_eq!(next.get(), bytes.len());
        assert_eq!(reopened.rows, loaned.rows);
        assert!(
            reopened
                .rows
                .contains("plan\tfunctions\t2\tlocals\t0\tblocks\t0\tstatements\t0")
        );

        let refused = PlanReport::capture_from(PathBuf::new(), &plan, bytes.len(), owner, |position| match position {
            0 => Ok(&*owner_slots[position]),
            _ => Err("first body product is missing".into()),
        });
        assert!(matches!(refused, Err(refusal) if refusal == "first body product is missing"));
        Ok(())
    }

    /// A short write covers only the prefix accepted by the destination.
    #[test]
    fn plan_digest_counts_only_bytes_accepted_by_a_partial_writer() -> std::io::Result<()> {
        let mut output = [0; 2];
        let mut digest = PlanDigest::new(&mut output[..]);
        assert_eq!(digest.write(b"abcdef")?, 2);
        digest.flush()?;
        let (count, hash) = digest.finish();
        assert_eq!(output, *b"ab");
        assert_eq!(count, 2, "the digest counted {count} bytes but the writer accepted 2");
        let expected: [u8; 32] = Sha256::digest(b"ab").into();
        assert_eq!(hash, expected);
        Ok(())
    }
}

/// Planned clone calls by the carrier copied. A list copy snapshots an existing vector or a lent slice.
#[derive(Default)]
struct CloneCounts {
    model: usize,
    enum_value: usize,
    closure: usize,
    list: usize,
}

impl CloneCounts {
    /// Count calls in the retained body before rustc can inline or eliminate them.
    fn for_function(function: &Function) -> Self {
        let mut counts = Self::default();
        for block in &function.blocks {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                continue;
            };
            match &callee.kind {
                CalleeKind::CloneModel(..) => counts.model += 1,
                CalleeKind::CloneEnum(..) => counts.enum_value += 1,
                CalleeKind::CloneClosure(..) => counts.closure += 1,
                CalleeKind::Instantiated(path, _)
                    if matches!(path.as_str(), "incan_native_runtime::clone_list" | "[]::to_vec") =>
                {
                    counts.list += 1;
                }
                _ => {}
            }
        }
        counts
    }

    /// Add one function's clone calls to the unit totals.
    fn add(&mut self, counts: &Self) {
        self.model += counts.model;
        self.enum_value += counts.enum_value;
        self.closure += counts.closure;
        self.list += counts.list;
    }
}

/// Nodes and calls attributable to one body, independent of how it was lent to the report.
#[derive(Default)]
struct BodyMetrics {
    locals: usize,
    blocks: usize,
    statements: usize,
    calls: usize,
    drops: usize,
    cleanup: CleanupMetrics,
    clones: CloneCounts,
}

impl BodyMetrics {
    /// Count a function's native executable and cleanup with its product still borrowed.
    fn for_function(function: &Function) -> Self {
        let mut metrics = Self {
            locals: function.locals.len(),
            blocks: function.blocks.len(),
            cleanup: cleanup_metrics(function),
            clones: CloneCounts::for_function(function),
            ..Self::default()
        };
        for block in &function.blocks {
            metrics.statements += block.statements.len();
            match block.terminator.kind {
                TerminatorKind::Call(..) => metrics.calls += 1,
                TerminatorKind::Drop(..) => metrics.drops += 1,
                _ => {}
            }
        }
        metrics
    }

    /// Keep the native report's existing ordering key for function rows.
    fn nodes(&self) -> usize {
        self.statements + self.blocks + self.locals
    }

    /// Add one body's counts to the whole-unit census and retain its maximum cleanup chain.
    fn add(&mut self, body: &Self) {
        self.locals += body.locals;
        self.blocks += body.blocks;
        self.statements += body.statements;
        self.calls += body.calls;
        self.drops += body.drops;
        self.cleanup.add(&body.cleanup);
        self.clones.add(&body.clones);
    }
}

/// A compact observation of the body after its executable allocation can be released.
struct BodyCensus {
    position: usize,
    metrics: BodyMetrics,
}

/// The native report retains a summary of each function, with a single aggregate census.
struct PlanCensus {
    functions: Vec<BodyCensus>,
    totals: BodyMetrics,
}

impl PlanCensus {
    /// Reserve one compact report row per expected function.
    fn new(count: usize) -> Self {
        Self {
            functions: Vec::with_capacity(count),
            totals: BodyMetrics::default(),
        }
    }

    /// Record one function while calculating the wire digest.
    fn record(&mut self, position: usize, function: &Function) {
        let metrics = BodyMetrics::for_function(function);
        self.totals.add(&metrics);
        self.functions.push(BodyCensus { position, metrics });
    }

    /// Write aggregate rows and rank functions by their retained node counts, then by name.
    fn write<'a>(mut self, report: &mut String, owner: impl Fn(usize) -> (&'a str, &'a str)) -> Result<(), String> {
        self.functions.sort_by(|left, right| {
            right
                .metrics
                .nodes()
                .cmp(&left.metrics.nodes())
                .then_with(|| owner(left.position).1.cmp(owner(right.position).1))
        });
        let BodyMetrics {
            locals,
            blocks,
            statements,
            calls,
            drops,
            cleanup,
            clones,
        } = &self.totals;
        let CleanupMetrics {
            blocks: cleanup_blocks,
            drops: cleanup_drops,
            roots: cleanup_roots,
            unique_roots: unique_cleanup_roots,
            chain_steps: cleanup_chain_steps,
            maximum_chain: maximum_cleanup_chain,
        } = cleanup;
        let CloneCounts {
            model: model_clones,
            enum_value: enum_clones,
            closure: closure_clones,
            list: list_clones,
        } = clones;
        writeln!(
            report,
            "plan\tfunctions\t{}\tlocals\t{locals}\tblocks\t{blocks}\tstatements\t{statements}\tcalls\t{calls}\tdrops\t{drops}\tcleanup-blocks\t{cleanup_blocks}\tcleanup-drops\t{cleanup_drops}\tcleanup-roots\t{cleanup_roots}\tunique-cleanup-roots\t{unique_cleanup_roots}\tcleanup-chain-steps\t{cleanup_chain_steps}\tmaximum-cleanup-chain\t{maximum_cleanup_chain}\tmodel-clones\t{model_clones}\tenum-clones\t{enum_clones}\tclosure-clones\t{closure_clones}\tlist-clones\t{list_clones}",
            self.functions.len(),
        )
        .map_err(format_error)?;
        for function in self.functions {
            let (file, name) = owner(function.position);
            function.write(report, file, name)?;
        }
        Ok(())
    }
}

impl BodyCensus {
    /// Write the same row for a loaned product or an independently reopened product.
    fn write(self, report: &mut String, file: &str, name: &str) -> Result<(), String> {
        let metrics = self.metrics;
        let nodes = metrics.nodes();
        let BodyMetrics {
            locals,
            blocks,
            statements,
            calls,
            drops,
            cleanup,
            clones,
        } = metrics;
        let CleanupMetrics {
            blocks: cleanup_blocks,
            drops: cleanup_drops,
            roots: cleanup_roots,
            unique_roots: unique_cleanup_roots,
            chain_steps: cleanup_chain_steps,
            maximum_chain: maximum_cleanup_chain,
        } = cleanup;
        let CloneCounts {
            model: model_clones,
            enum_value: enum_clones,
            closure: closure_clones,
            list: list_clones,
        } = clones;
        writeln!(
            report,
            "plan-function\t{nodes}\tstatements\t{statements}\tblocks\t{blocks}\tlocals\t{locals}\tcalls\t{calls}\tdrops\t{drops}\tcleanup-blocks\t{cleanup_blocks}\tcleanup-drops\t{cleanup_drops}\tcleanup-roots\t{cleanup_roots}\tunique-cleanup-roots\t{unique_cleanup_roots}\tcleanup-chain-steps\t{cleanup_chain_steps}\tmaximum-cleanup-chain\t{maximum_cleanup_chain}\tmodel-clones\t{model_clones}\tenum-clones\t{enum_clones}\tclosure-clones\t{closure_clones}\tlist-clones\t{list_clones}\t{file}\t{name}",
        )
        .map_err(format_error)
    }
}

/// Physical cleanup nodes and the rooted chain lengths that fallible terminators can enter.
#[derive(Default)]
struct CleanupMetrics {
    blocks: usize,
    drops: usize,
    roots: usize,
    unique_roots: usize,
    chain_steps: usize,
    maximum_chain: usize,
}

impl CleanupMetrics {
    /// Add ordered body observations while keeping the longest chain across all observed functions.
    fn add(&mut self, body: &Self) {
        self.blocks += body.blocks;
        self.drops += body.drops;
        self.roots += body.roots;
        self.unique_roots += body.unique_roots;
        self.chain_steps += body.chain_steps;
        self.maximum_chain = self.maximum_chain.max(body.maximum_chain);
    }
}

/// Count cleanup storage separately from ordinary drops and follow every unwind root through its drop tail.
fn cleanup_metrics(function: &Function) -> CleanupMetrics {
    let blocks = function.blocks.iter().filter(|block| block.cleanup).count();
    let drops = function
        .blocks
        .iter()
        .filter(|block| block.cleanup && matches!(block.terminator.kind, TerminatorKind::Drop(..)))
        .count();
    let mut roots = Vec::new();
    for block in &function.blocks {
        match &block.terminator.kind {
            TerminatorKind::Call(_, _, _, _, action)
            | TerminatorKind::Drop(_, _, action)
            | TerminatorKind::AssertOverflow(_, _, _, _, _, action) => retain_cleanup_root(action, &mut roots),
            TerminatorKind::Await(_, _, _, _, action, drop_action) => {
                retain_cleanup_root(action, &mut roots);
                retain_cleanup_root(drop_action, &mut roots);
            }
            _ => {}
        }
    }
    let unique_roots = roots.iter().copied().collect::<std::collections::BTreeSet<_>>().len();
    let mut chain_steps = 0;
    let mut maximum_chain = 0;
    for root in &roots {
        let length = cleanup_chain_length(function, *root);
        chain_steps += length;
        maximum_chain = maximum_chain.max(length);
    }
    CleanupMetrics {
        blocks,
        drops,
        roots: roots.len(),
        unique_roots,
        chain_steps,
        maximum_chain,
    }
}

/// Retain only explicit cleanup actions; continue and terminate actions do not enter an owned-value chain.
fn retain_cleanup_root(action: &Unwind, roots: &mut Vec<i64>) {
    if let Unwind::Cleanup(target) = action {
        roots.push(*target);
    }
}

/// Follow one validated cleanup chain until its resume block, refusing malformed indices or cycles in diagnostic code.
fn cleanup_chain_length(function: &Function, root: i64) -> usize {
    let mut current = root;
    let mut visited = std::collections::BTreeSet::new();
    let mut length = 0;
    while visited.insert(current) {
        let Ok(index) = usize::try_from(current) else {
            break;
        };
        let Some(block) = function.blocks.get(index) else {
            break;
        };
        if !block.cleanup {
            break;
        }
        match &block.terminator.kind {
            TerminatorKind::Drop(_, target, _) => {
                length += 1;
                current = *target;
            }
            TerminatorKind::UnwindResume => break,
            _ => break,
        }
    }
    length
}

/// Record rustc's codegen partitions and rank unique mono items by rustc's MIR-derived size estimate.
pub(crate) fn write_monomorphization(tcx: TyCtxt<'_>, report: &mut String) -> Result<(), String> {
    let partitions = tcx.collect_and_partition_mono_items(());
    let mut records: BTreeMap<String, MonoRecord> = BTreeMap::new();
    let mut cross_crate_calls = BTreeSet::new();
    let mut placements = 0;
    for unit in partitions.codegen_units {
        writeln!(
            report,
            "codegen-unit\t{}\titems\t{}\tsize-estimate\t{}",
            unit.name(),
            unit.items().len(),
            unit.size_estimate(),
        )
        .map_err(format_error)?;
        for (item, data) in unit.items() {
            placements += 1;
            let symbol = item.symbol_name(tcx).to_string();
            let (category, definition) = mono_identity(tcx, *item);
            if !records.contains_key(&symbol) {
                record_cross_crate_calls(tcx, *item, &definition, &mut cross_crate_calls);
            }
            let record = records.entry(symbol).or_insert_with(|| MonoRecord {
                category,
                definition,
                size_estimate: data.size_estimate,
                codegen_units: Vec::new(),
            });
            record.size_estimate = record.size_estimate.max(data.size_estimate);
            record.codegen_units.push(unit.name().to_string());
        }
    }
    let drop_glue = records.values().filter(|record| record.category == "drop-glue").count();
    let generic = records.values().filter(|record| record.category == "generic").count();
    writeln!(
        report,
        "mono\tunique\t{}\tplacements\t{placements}\tdrop-glue\t{drop_glue}\tgeneric\t{generic}\tcodegen-units\t{}",
        records.len(),
        partitions.codegen_units.len(),
    )
    .map_err(format_error)?;
    let mut ranked = records.into_iter().collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        right
            .1
            .size_estimate
            .cmp(&left.1.size_estimate)
            .then_with(|| left.0.cmp(&right.0))
    });
    for (symbol, record) in ranked {
        writeln!(
            report,
            "mono-item\t{}\t{}\tplacements\t{}\t{}\t{}\t{}",
            record.size_estimate,
            record.category,
            record.codegen_units.len(),
            record.codegen_units.join(","),
            record.definition,
            symbol,
        )
        .map_err(format_error)?;
    }
    for (caller, callee, inlined, available, eligible) in cross_crate_calls {
        let action = if inlined { "mir-inline" } else { "mir-call" };
        writeln!(
            report,
            "{action}\t{caller}\t{callee}\tmetadata-mir\t{available}\teligible\t{eligible}"
        )
        .map_err(format_error)?;
    }
    Ok(())
}

/// Observe external calls and inlined source scopes in the consumer's optimized MIR. Record the callee's
/// metadata bits alongside the call so an available body is distinguishable from an actual inline.
fn record_cross_crate_calls<'tcx>(
    tcx: TyCtxt<'tcx>,
    item: MonoItem<'tcx>,
    caller: &str,
    rows: &mut BTreeSet<(String, String, bool, bool, bool)>,
) {
    let MonoItem::Fn(instance) = item else {
        return;
    };
    if !matches!(instance.def, InstanceKind::Item(def) if def.is_local()) {
        return;
    }
    let body = tcx.instance_mir(instance.def);
    let inlined = body
        .source_scopes
        .iter()
        .filter_map(|scope| scope.inlined.map(|(callee, _)| (callee.def_id(), true)));
    let calls = body.basic_blocks.iter().filter_map(|block| {
        let terminator = block.terminator.as_ref()?;
        let (mir::TerminatorKind::Call { func, .. } | mir::TerminatorKind::TailCall { func, .. }) = &terminator.kind
        else {
            return None;
        };
        func.const_fn_def().map(|(callee, _)| (callee, false))
    });
    for (callee, inlined) in inlined.chain(calls).filter(|(callee, _)| !callee.is_local()) {
        rows.insert((
            caller.to_owned(),
            tcx.def_path_str(callee),
            inlined,
            tcx.is_mir_available(callee),
            tcx.cross_crate_inlinable(callee),
        ));
    }
}

/// Give each mono item a stable diagnostic category and a readable defining path.
fn mono_identity(tcx: TyCtxt<'_>, item: MonoItem<'_>) -> (&'static str, String) {
    match item {
        MonoItem::Fn(instance) => {
            let category = match instance.def {
                InstanceKind::Shim(ShimKind::DropGlue(_, _)) => "drop-glue",
                InstanceKind::Item(_) if instance.args.non_erasable_generics().next().is_some() => "generic",
                InstanceKind::Item(_) => "function",
                _ => "shim",
            };
            (category, tcx.def_path_str(instance.def_id()))
        }
        MonoItem::Static(definition) => ("static", tcx.def_path_str(definition)),
        MonoItem::GlobalAsm(item) => ("global-asm", format!("{item:?}")),
    }
}
