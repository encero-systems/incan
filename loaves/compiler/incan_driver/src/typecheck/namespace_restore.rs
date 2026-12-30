//! Restore the unchanged namespaces a pass reuses, against the pass's Loaves. A stored namespace that cannot be
//! restored, for any reason, is not reused: its module is checked again, and the reason is traced with the module.

use std::path::Path;
use std::sync::Arc;

use incan_frontend::checker_records::GraphNamespaceInterface;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::typechecker::ModuleDependencyInterface;

/// One reused namespace to restore: its module index and path, its admitted surface, and whether a checker in this
/// pass reads it, so it is installed and not only restored.
pub(super) type SelectedNamespace<'a> = (usize, &'a Path, &'a Arc<dyn GraphNamespaceInterface>, bool);

/// What restoring one selected namespace gave: its installed tables when a checker reads it, nothing more when only a
/// later consumer reads it, or the reason it cannot be restored.
pub(super) type RestoredNamespace = (usize, Result<Option<Arc<ModuleDependencyInterface>>, String>);

/// Restore each selected namespace against `loaves`, and install the ones a checked module reads, admitting the
/// compiled types they name under the provider instances `loaves` selects. Disjoint immutable interfaces can be
/// decoded independently. The requesting checker still installs their tables in source dependency order. Only a
/// worker that cannot start is an error; each namespace's own refusal is its result.
pub(super) fn restore_namespaces(
    selected: &[SelectedNamespace<'_>],
    loaves: &Arc<LoafIndex>,
) -> Result<Vec<RestoredNamespace>, String> {
    /// Restore one contiguous batch in dependency order and retain its original module indexes.
    fn restore(
        batch: &[SelectedNamespace<'_>],
        parent: &tracing::Span,
        loaves: &Arc<LoafIndex>,
    ) -> Vec<RestoredNamespace> {
        batch
            .iter()
            .map(|&(index, path, interface, read)| {
                let _install = tracing::trace_span!(target: "incan::invocation", parent: parent,
                    "incan_driver::restore_dependency_interface", module = %path.display())
                .entered();
                let restored = if read {
                    interface
                        .installable(loaves)
                        .map(|installed| Some(installed.rebound_to(loaves)))
                } else {
                    interface.restore(loaves).map(|()| None)
                };
                (index, restored)
            })
            .collect()
    }

    const MAX_WORKERS: usize = 4;
    let parent = tracing::Span::current();
    if selected.len() < MAX_WORKERS * 2 {
        return Ok(restore(selected, &parent, loaves));
    }
    let available = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let jobs = crate::invocation_inputs::setting("INCAN_JOBS")
        .and_then(|value| value.into_string().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(MAX_WORKERS);
    let workers = available.min(jobs).clamp(1, MAX_WORKERS);
    if workers == 1 {
        return Ok(restore(selected, &parent, loaves));
    }
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for batch in selected.chunks(selected.len().div_ceil(workers)) {
            let dispatch = &dispatch;
            let parent = &parent;
            let task = std::thread::Builder::new()
                .name(format!("incan-namespace-{}", batch[0].0))
                .stack_size(incan_frontend::compiler_stack::compiler_stack_bytes())
                .spawn_scoped(scope, move || {
                    tracing::dispatcher::with_default(dispatch, || restore(batch, parent, loaves))
                })
                .map_err(|error| format!("could not start dependency interface worker: {error}"))?;
            tasks.push(task);
        }
        let mut restored = Vec::with_capacity(selected.len());
        for task in tasks {
            match task.join() {
                Ok(result) => restored.extend(result),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
        Ok(restored)
    })
}

/// Trace why a reused namespace is not used, where the module's other reuse reasons are traced.
pub(super) fn trace_refused(path: &Path, reason: &str) {
    tracing::debug!(target: "incan::invocation", module = %path.display(), reason,
        "incan_driver::restored_namespace_checked_again");
}
