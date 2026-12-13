//! Opt-in native-plan and monomorphization measurements for one completed analysis.

use crate::plan::{CalleeKind, Function, Plan, TerminatorKind, Unwind};
use rustc_middle::mir;
use rustc_middle::mono::MonoItem;
use rustc_middle::ty::{InstanceKind, ShimKind, TyCtxt};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io::{self, BufWriter};

/// One unique monomorphized symbol and every codegen unit that contains it.
struct MonoRecord {
    category: &'static str,
    definition: String,
    size_estimate: usize,
    codegen_units: Vec<String>,
}

/// The report's Plan rows, ready before executable frames are consumed by MIR.
pub(crate) struct PlanCensus {
    path: std::ffi::OsString,
    report: String,
}

impl PlanCensus {
    /// Append the cached monomorphization query codegen uses and write the complete report after analysis succeeds.
    pub(crate) fn write(mut self, tcx: TyCtxt<'_>) -> Result<(), String> {
        write_monomorphization(tcx, &mut self.report)?;
        std::fs::write(self.path, self.report).map_err(|error| format!("cannot write native plan report: {error}"))
    }
}

/// Observe the complete Plan only when requested, before executable frames give their bodies to rustc.
pub(crate) fn capture(plan: &Plan) -> Result<Option<PlanCensus>, String> {
    let Some(path) = incan_driver::invocation_inputs::setting("INCAN_NATIVE_PLAN_REPORT") else {
        return Ok(None);
    };
    let mut report = String::from("incan-native-plan-report\t2\n");
    let (bytes, sha256) = whole_plan_digest(plan)?;
    writeln!(report, "plan-postcard\tbytes\t{bytes}\tsha256\t{}", hex::encode(sha256)).map_err(format_error)?;
    write_plan(plan, &mut report)?;
    Ok(Some(PlanCensus { path, report }))
}

/// The refusal for a report row that cannot be formatted, naming the report it belonged to.
fn format_error(error: std::fmt::Error) -> String {
    format!("cannot format the native plan report: {error}")
}

/// Hash every ordered input to the adapter without allocating a second encoded native plan.
fn whole_plan_digest(plan: &Plan) -> Result<(usize, [u8; 32]), String> {
    let writer = postcard::to_io(plan, BufWriter::with_capacity(64 * 1024, PlanDigest::new(io::sink())))
        .map_err(|error| format!("cannot encode the native plan for its digest: {error}"))?;
    let digest = writer
        .into_inner()
        .map_err(|error| format!("cannot flush the native plan digest: {error}"))?;
    Ok(digest.finish())
}

/// A library's native symbol namespace follows the lowered code, target and compiler options. Remap sources are
/// placement details and the existing metadata argument includes the raw documentation being projected away.
pub(crate) fn library_metadata(
    plan: &Plan,
    root: &std::path::Path,
    target: &str,
    args: &mut [String],
) -> Result<(), String> {
    let Some(metadata) = args.iter().position(|arg| arg.starts_with("-Cmetadata=incan-unit-")) else {
        return Ok(());
    };
    let (_, plan_digest) = incan_mir_plan_native::with_logical_span_paths(root, || whole_plan_digest(plan))?;
    let options = args.iter().enumerate().filter_map(|(index, arg)| {
        if index == metadata || arg == "--remap-path-prefix" {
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
    digest.update(plan_digest);
    for input in std::iter::once(target).chain(options) {
        digest.update(input.len().to_string());
        digest.update(b":");
        digest.update(input);
    }
    args[metadata] = format!("-Cmetadata=incan-library-plan-{}", hex::encode(digest.finalize()));
    Ok(())
}

/// Count and fingerprint the bytes an existing serialization feeds to its writer.
pub(crate) struct PlanDigest<W> {
    writer: W,
    bytes: usize,
    sha256: Sha256,
}

impl<W> PlanDigest<W> {
    /// Observe a new byte stream forwarded to `writer`.
    pub(crate) fn new(writer: W) -> Self {
        Self {
            writer,
            bytes: 0,
            sha256: Sha256::new(),
        }
    }

    /// Consume a completed observation and return its byte count and SHA-256.
    pub(crate) fn finish(self) -> (usize, [u8; 32]) {
        (self.bytes, self.sha256.finalize().into())
    }
}

impl<W: io::Write> io::Write for PlanDigest<W> {
    /// Forward this write and fingerprint the exact prefix the destination accepted.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let accepted = self.writer.write(bytes)?;
        self.sha256.update(&bytes[..accepted]);
        self.bytes += accepted;
        Ok(accepted)
    }

    /// Flush the underlying stream before its caller releases the digest.
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

#[cfg(test)]
mod digest_tests {
    use super::{Digest, Plan, PlanDigest, Sha256, library_metadata, whole_plan_digest};
    use std::io::Write;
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
            library_metadata(&plan, Path::new(root), target, &mut args)?;
            metadata.push(args.remove(0));
        }
        assert_ne!(metadata[0], "-Cmetadata=incan-unit-input");
        assert_eq!(metadata[0], metadata[1]);
        assert_ne!(metadata[1], metadata[2]);
        Ok(())
    }

    /// The report covers the exact serialized plan, including the buffered tail and entry order.
    #[test]
    fn native_plan_digest_covers_exact_postcard_bytes() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("fixture.incn", 1, 1);
        let mut plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span);
        plan.programs = vec!["first".repeat(14_000), String::from("second")];
        let bytes = postcard::to_allocvec(&plan).map_err(|error| format!("cannot encode the test plan: {error}"))?;
        let expected: [u8; 32] = Sha256::digest(&bytes).into();
        assert_eq!(whole_plan_digest(&plan)?, (bytes.len(), expected));
        plan.programs.swap(0, 1);
        assert_ne!(whole_plan_digest(&plan)?, (bytes.len(), expected));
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

/// Record aggregate plan nodes and rank authored functions by their exact retained body-node counts.
fn write_plan(plan: &Plan, report: &mut String) -> Result<(), String> {
    let mut functions = Vec::with_capacity(plan.functions.len());
    let mut total_locals = 0;
    let mut total_blocks = 0;
    let mut total_statements = 0;
    let mut total_calls = 0;
    let mut total_drops = 0;
    let mut total_cleanup_blocks = 0;
    let mut total_cleanup_drops = 0;
    let mut total_cleanup_roots = 0;
    let mut total_unique_cleanup_roots = 0;
    let mut total_cleanup_chain_steps = 0;
    let mut maximum_cleanup_chain = 0;
    let mut total_clones = CloneCounts::default();
    for function in &plan.functions {
        let blocks = function.blocks.len();
        let statements = function
            .blocks
            .iter()
            .map(|block| block.statements.len())
            .sum::<usize>();
        let calls = function
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator.kind, TerminatorKind::Call(..)))
            .count();
        let drops = function
            .blocks
            .iter()
            .filter(|block| matches!(block.terminator.kind, TerminatorKind::Drop(..)))
            .count();
        let cleanup = cleanup_metrics(function);
        let clones = CloneCounts::for_function(function);
        total_locals += function.locals.len();
        total_blocks += blocks;
        total_statements += statements;
        total_calls += calls;
        total_drops += drops;
        total_cleanup_blocks += cleanup.blocks;
        total_cleanup_drops += cleanup.drops;
        total_cleanup_roots += cleanup.roots;
        total_unique_cleanup_roots += cleanup.unique_roots;
        total_cleanup_chain_steps += cleanup.chain_steps;
        maximum_cleanup_chain = maximum_cleanup_chain.max(cleanup.maximum_chain);
        total_clones.add(&clones);
        functions.push((
            statements + blocks + function.locals.len(),
            statements,
            blocks,
            function.locals.len(),
            calls,
            drops,
            cleanup.blocks,
            cleanup.drops,
            cleanup.roots,
            cleanup.unique_roots,
            cleanup.chain_steps,
            cleanup.maximum_chain,
            clones,
            function.span.file.as_str(),
            function.name.as_str(),
        ));
    }
    functions.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.14.cmp(right.14)));
    let CloneCounts {
        model: total_model_clones,
        enum_value: total_enum_clones,
        closure: total_closure_clones,
        list: total_list_clones,
    } = total_clones;
    writeln!(
        report,
        "plan\tfunctions\t{}\tlocals\t{total_locals}\tblocks\t{total_blocks}\tstatements\t{total_statements}\tcalls\t{total_calls}\tdrops\t{total_drops}\tcleanup-blocks\t{total_cleanup_blocks}\tcleanup-drops\t{total_cleanup_drops}\tcleanup-roots\t{total_cleanup_roots}\tunique-cleanup-roots\t{total_unique_cleanup_roots}\tcleanup-chain-steps\t{total_cleanup_chain_steps}\tmaximum-cleanup-chain\t{maximum_cleanup_chain}\tmodel-clones\t{total_model_clones}\tenum-clones\t{total_enum_clones}\tclosure-clones\t{total_closure_clones}\tlist-clones\t{total_list_clones}",
        plan.functions.len(),
    )
    .map_err(format_error)?;
    for (
        nodes,
        statements,
        blocks,
        locals,
        calls,
        drops,
        cleanup_blocks,
        cleanup_drops,
        cleanup_roots,
        unique_cleanup_roots,
        cleanup_chain_steps,
        maximum_cleanup_chain,
        CloneCounts {
            model: model_clones,
            enum_value: enum_clones,
            closure: closure_clones,
            list: list_clones,
        },
        file,
        name,
    ) in functions
    {
        writeln!(
            report,
            "plan-function\t{nodes}\tstatements\t{statements}\tblocks\t{blocks}\tlocals\t{locals}\tcalls\t{calls}\tdrops\t{drops}\tcleanup-blocks\t{cleanup_blocks}\tcleanup-drops\t{cleanup_drops}\tcleanup-roots\t{cleanup_roots}\tunique-cleanup-roots\t{unique_cleanup_roots}\tcleanup-chain-steps\t{cleanup_chain_steps}\tmaximum-cleanup-chain\t{maximum_cleanup_chain}\tmodel-clones\t{model_clones}\tenum-clones\t{enum_clones}\tclosure-clones\t{closure_clones}\tlist-clones\t{list_clones}\t{file}\t{name}",
        )
        .map_err(format_error)?;
    }
    Ok(())
}

/// Physical cleanup nodes and the rooted chain lengths that fallible terminators can enter.
struct CleanupMetrics {
    blocks: usize,
    drops: usize,
    roots: usize,
    unique_roots: usize,
    chain_steps: usize,
    maximum_chain: usize,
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
fn write_monomorphization(tcx: TyCtxt<'_>, report: &mut String) -> Result<(), String> {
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
