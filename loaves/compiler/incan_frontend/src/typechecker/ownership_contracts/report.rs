//! Source diagnostic projection of validated ownership conflicts. Related locations follow graph reachability,
//! including reborrow ancestry, rather than selecting a later textual occurrence of the same name.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::CanonicalSymbolId;

use super::flow::{Access, Analysis, ConflictKind, Event, Graph, LoanId, LoanKind, Place, Projection, Root};
use crate::ast::Span;
use crate::diagnostics::CompileError;
use crate::typechecker::TypeCheckInfo;

/// Projection data borrowed only while rendering this body's conflicts. Each affected invocation's field transfers
/// are indexed once; diagnostics neither clone its graph nor repeatedly scan it for later uses of one capture.
type CaptureFields<'a> = BTreeMap<Span, BTreeMap<&'a CanonicalSymbolId, &'a Place>>;

/// Explain unsupported call boundaries at the call itself, keeping internal proof vocabulary out of the user's
/// diagnosis. Other source restrictions retain their existing diagnostics and their more specific remedies.
pub(super) fn unavailable_call_diagnostic(
    unavailable: &super::source::Unavailable,
    owner: Span,
) -> Option<CompileError> {
    let (message, hint) = match unavailable.reason.as_str() {
        "call has no selected explicit input access facts" => (
            "This call does not declare how it borrows or takes its inputs",
            "Give the called function explicit input ownership annotations and, if its result borrows, a `from` source",
        ),
        "call result needs retained dependency facts" => (
            "The source of the borrowed value returned by this call cannot be proved",
            "Extract the carried value with a match, or use an independent owned result",
        ),
        "selected Result.map_err receiver needs checked retained dependency facts"
        | "selected Result.map_err callback needs checked capture dependencies" => (
            "This error-mapping call cannot preserve the value it borrows",
            "Use an explicit `.clone()` and match its result to map the error independently",
        ),
        _ => return None,
    };
    Some(
        CompileError::type_error(message.into(), unavailable.span)
            .with_stable_code("INCAN-T0123")
            .with_hint(hint)
            .with_related_span(owner, "this function declares an ownership contract"),
    )
}

/// Render conflicts only from a successfully validated graph. The result retains structured locations for CLI,
/// editor and serialized diagnostic projections; native storage selection is not involved.
pub(super) fn conflicts(graph: &Graph, analysis: &Analysis, facts: &TypeCheckInfo) -> Vec<CompileError> {
    let mut projected: Vec<ProjectedConflict> = Vec::new();
    let mut capture_fields = CaptureFields::new();
    for conflict in &analysis.conflicts {
        if super::dictionary::owns_conflict(graph, analysis, conflict) {
            continue;
        }
        if let Some(error) = super::loop_items::conflict(graph, conflict) {
            projected.push(ProjectedConflict {
                error,
                priority: 0,
                builtin: None,
            });
            if !explicit_flow_required(graph, facts) {
                continue;
            }
        } else if super::loop_items::owns_conflict(graph, conflict) && !explicit_flow_required(graph, facts) {
            continue;
        }
        let operation = &graph.nodes[conflict.node];
        if let ConflictKind::Escapes(loan, used) = conflict.kind {
            projected.push(ProjectedConflict {
                error: super::lazy_exits::escaped_reader(graph, conflict.node, loan, used),
                priority: 0,
                builtin: None,
            });
            continue;
        }
        if let Some(error) = super::iteration::conflict(graph, facts, conflict) {
            projected.push(ProjectedConflict {
                error,
                priority: 0,
                builtin: None,
            });
            if !explicit_flow_required(graph, facts) {
                continue;
            }
        }
        if let Some(loan) = builtin_conflict_loan(graph, analysis, facts, conflict) {
            let error = builtin_result_conflict(graph, analysis, facts, conflict.node, loan);
            let priority = builtin_conflict_priority(&operation.event);
            let key = builtin_conflict_key(graph, analysis, facts, conflict.node, loan);
            if projected.iter().any(|current| {
                current.priority > priority
                    && current.error.span.start < error.span.start
                    && current.builtin.as_ref() == Some(&key)
            }) {
                continue;
            }
            if let Some(current) = projected
                .iter_mut()
                .find(|current| current.error.span == error.span && current.builtin.as_ref() == Some(&key))
            {
                if priority > current.priority {
                    current.error = error;
                    current.priority = priority;
                }
            } else {
                projected.push(ProjectedConflict {
                    error,
                    priority,
                    builtin: Some(key),
                });
            }
            continue;
        }
        let message = match conflict.kind {
            ConflictKind::Permission => "This operation requires access not granted by its ownership contract",
            ConflictKind::ActiveLoan(_)
                if matches!(
                    operation.event,
                    Event::Access {
                        access: Access::Move,
                        ..
                    }
                ) =>
            {
                "Moving this value conflicts with a live borrow of the same storage"
            }
            ConflictKind::ActiveLoan(_) => "This operation conflicts with a live borrow of the same storage",
            ConflictKind::Moved(_) => "This storage may already have been moved on a path reaching this operation",
            ConflictKind::UnavailableLoan(_) => "This borrow has not been established on every path reaching its use",
            ConflictKind::Outlives(_) | ConflictKind::Escapes(..) => {
                "This stored value keeps a borrow that ends before its holder"
            }
        };
        let error = CompileError::type_error(message.into(), operation.span).with_stable_code("INCAN-T0126");
        let error = match conflict.kind {
            ConflictKind::Permission => permission_origin(error, graph, facts, &operation.event),
            ConflictKind::Moved(origin) if partial_kept_preset(graph, origin, facts) => error
                .with_related_span(
                    graph.nodes[origin].span,
                    "a partial whose target keeps this value takes it here",
                )
                .with_hint(
                    "Preset a copy the partial owns, `.clone()` of the value, or use the value before the partial",
                ),
            ConflictKind::Moved(origin) => {
                moved_storage_diagnostic(error, graph, facts, origin, &operation.event, &mut capture_fields)
            }
            ConflictKind::UnavailableLoan(loan) => error
                .with_related_span(graph.loans[loan.0].span, "this borrow is established here")
                .with_hint("Establish the borrow on every path that reaches its use"),
            ConflictKind::Outlives(loan) | ConflictKind::Escapes(loan, _) => error
                .with_related_span(graph.loans[loan.0].span, "the borrowed storage is reached here")
                .with_hint("Store a value that owns what it holds, or keep the holder local to this function"),
            ConflictKind::ActiveLoan(loan) if partial_loan(graph, facts, loan).is_some() => {
                partial_conflict(graph, analysis, facts, conflict.node, loan).unwrap_or(error)
            }
            ConflictKind::ActiveLoan(loan) if entry_loan(graph, facts, loan).is_some() => {
                entry_conflict(graph, analysis, facts, conflict.node, loan).unwrap_or(error)
            }
            ConflictKind::ActiveLoan(loan) => {
                let use_ = dependent_use(graph, analysis, conflict.node, loan);
                let mut error = error;
                if let Some(origin) = use_
                    .as_ref()
                    .and_then(|use_| captured_shared_field_origin(graph, facts, loan, use_))
                {
                    error = error.with_related_span(origin, "the captured local first borrows this field here");
                }
                error = error.with_related_span(graph.loans[loan.0].span, "conflicting borrow starts here");
                if let Some(use_) = use_ {
                    let message = use_.holder.as_ref().map_or_else(
                        || "this reachable use keeps the borrow live".to_owned(),
                        |holder| format!("this use of '{}' keeps the borrow live", holder.declaration_name),
                    );
                    error = error.with_related_span(use_.span, message);
                }
                error.with_hint("Finish the dependent use before accessing the overlapping place")
            }
        };
        projected.push(ProjectedConflict {
            error,
            priority: 0,
            builtin: None,
        });
    }
    projected.into_iter().map(|conflict| conflict.error).collect()
}

/// Return whether this body independently requires an explicit ownership graph. Such bodies historically reported
/// the precise iteration refusal and the general graph conflict, so consolidation preserves both projections.
fn explicit_flow_required(graph: &Graph, facts: &TypeCheckInfo) -> bool {
    facts.declarations.ownership_contracts.contains_key(&graph.owner)
        || facts.protocols.explicit_local_modes.has_owner(&graph.owner)
        || facts
            .protocols
            .explicit_input_calls
            .of(&graph.owner)
            .any(|(_, call)| call.kind == super::InputCallKind::Explicit)
}

/// One emitted diagnostic and the lazy-reader identity used to collapse graph-level duplicates and cascades.
struct ProjectedConflict {
    error: CompileError,
    priority: u8,
    builtin: Option<BuiltinConflictKey>,
}

/// Stable source facts that distinguish one retained reader of one place from another.
#[derive(PartialEq, Eq)]
struct BuiltinConflictKey {
    reader: Span,
    source: Place,
}

/// Prefer the ownership-changing event when one synthetic escape boundary also records a source read.
fn builtin_conflict_priority(event: &Event) -> u8 {
    match event {
        Event::Access {
            access: Access::Move, ..
        } => 4,
        Event::Access {
            access: Access::Replace,
            ..
        } => 3,
        Event::Access {
            access: Access::Write, ..
        } => 2,
        Event::Access {
            access: Access::Read, ..
        } => 1,
        Event::Borrow(_) | Event::Nothing => 0,
    }
}

/// Recover the canonical source and reader origin before wording projects either into a diagnostic.
fn builtin_conflict_key(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
    node: usize,
    loan: LoanId,
) -> BuiltinConflictKey {
    let use_ = dependent_use(graph, analysis, node, loan);
    let reader = lazy_reader(graph, facts, loan, use_.map(|use_| use_.loan));
    BuiltinConflictKey {
        reader: reader.span,
        source: graph.loans[loan.0].source.clone(),
    }
}

/// Select the retained builtin loan responsible for this conflict, including a permission or moved conflict emitted
/// at the same synthetic escape boundary.
fn builtin_conflict_loan(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
    conflict: &super::flow::Conflict,
) -> Option<LoanId> {
    let direct = match conflict.kind {
        ConflictKind::ActiveLoan(loan) | ConflictKind::UnavailableLoan(loan) | ConflictKind::Outlives(loan) => {
            Some(loan)
        }
        ConflictKind::Escapes(..) => None,
        ConflictKind::Permission | ConflictKind::Moved(_) => match graph.nodes[conflict.node].event {
            Event::Access {
                through: Some(loan), ..
            } => Some(loan),
            _ => analysis.conflicts.iter().find_map(|candidate| {
                (candidate.node == conflict.node)
                    .then_some(candidate)
                    .and_then(|candidate| match candidate.kind {
                        ConflictKind::ActiveLoan(loan) => Some(loan),
                        _ => None,
                    })
            }),
        },
    }?;
    let mut loan = Some(direct);
    while let Some(id) = loan {
        if super::builtins::lazy_result_loan(graph, facts, id) {
            return Some(id);
        }
        loan = graph.loans.get(id.0)?.parent;
    }
    None
}

/// Explain a lazy builtin conflict using the source place, the conflicting action and the dependent later use.
fn builtin_result_conflict(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
    node: usize,
    loan: LoanId,
) -> CompileError {
    let operation = &graph.nodes[node];
    let retained = &graph.loans[loan.0];
    let source = display_place(&retained.source);
    let (action, completed, ongoing) = match operation.event {
        Event::Borrow(_) => ("borrow", "borrowed", "borrowing"),
        Event::Access {
            access: Access::Read, ..
        } => ("read", "read", "reading"),
        Event::Access {
            access: Access::Write, ..
        } => ("change", "changed", "changing"),
        Event::Access {
            access: Access::Replace,
            ..
        } => ("replace", "replaced", "replacing"),
        Event::Access {
            access: Access::Move, ..
        } => ("move", "moved", "moving"),
        Event::Nothing => ("access", "accessed", "accessing"),
    };
    let use_ = dependent_use(graph, analysis, node, loan);
    let reader = lazy_reader(graph, facts, loan, use_.as_ref().map(|use_| use_.loan));
    let subject = reader.subject();
    if matches!(
        operation.event,
        Event::Access {
            access: Access::Move,
            ..
        }
    ) && reader.span == operation.span
        && use_.as_ref().is_some_and(|use_| use_.span == operation.span)
    {
        let mut error = CompileError::type_error(
            format!("cannot let {subject} escape while it is still reading `{source}`"),
            operation.span,
        )
        .with_stable_code("INCAN-T0001")
        .with_related_span(operation.span, format!("{subject} reads `{source}` and escapes here"));
        if let Some(clause) = later_clause_source(graph, loan, &reader) {
            error = error.with_related_span(clause, format!("its later `for` clause iterates `{source}` here"));
        }
        return error.with_hint(call_reader_hint(facts, &reader, &source, reader.escape_hint(&source)));
    }
    let mut error = CompileError::type_error(
        format!("cannot {action} `{source}` while {subject} is still reading it"),
        operation.span,
    )
    .with_stable_code("INCAN-T0001")
    .with_related_span(reader.span, reader.origin_label(&source));
    if let Some(clause) = later_clause_source(graph, loan, &reader) {
        error = error.with_related_span(clause, format!("its later `for` clause iterates `{source}` here"));
    }
    error = error.with_related_span(operation.span, format!("`{source}` is {completed} here"));
    if let Some(use_) = use_ {
        error = error.with_related_span(use_.span, reader.use_label());
    }
    error.with_hint(call_reader_hint(facts, &reader, &source, reader.hint(&source, ongoing)))
}

/// A source call's lending signature can be replaced by an owned-list boundary or by an eager result. Keep the
/// established local-reader wording while naming those fixes for the returned reader's caller.
fn call_reader_hint(facts: &TypeCheckInfo, reader: &LazyReader, source: &str, hint: String) -> String {
    if facts.resolved_builtin_method_call(reader.span).is_none()
        && facts
            .expr_type(reader.span)
            .is_some_and(|ty| ty.iterator_item_type().is_some())
    {
        format!("{hint}; collect the values first, or pass `{source}` onward as owned")
    } else {
        hint
    }
}

/// The source span of the later `for` clause whose list the retained loan reads, when a generator retains a list one
/// of its later clauses iterates: that clause's own loan is an ancestor held at its source, inside the generator.
fn later_clause_source(graph: &Graph, loan: LoanId, reader: &LazyReader) -> Option<Span> {
    if reader.kind != "generator expression" {
        return None;
    }
    let reader = reader.span;
    let source = &graph.loans.get(loan.0)?.source;
    std::iter::successors(graph.loans.get(loan.0)?.parent, |id| graph.loans.get(id.0)?.parent).find_map(|id| {
        let ancestor = graph.loans.get(id.0)?;
        (ancestor.source == *source
            && ancestor.span != reader
            && reader.start <= ancestor.span.start
            && ancestor.span.end <= reader.end)
            .then_some(ancestor.span)
    })
}

/// One source-level lazy reader, named when the retained value itself has a local binding, or the local alias whose
/// borrow the conflict keeps.
struct LazyReader {
    name: Option<String>,
    kind: &'static str,
    span: Span,
}

impl LazyReader {
    /// Name the value whose retained read conflicts with the requested operation.
    fn subject(&self) -> String {
        match &self.name {
            Some(name) => format!("`{name}`"),
            None if self.kind == "generator expression" => "the generator expression".into(),
            None => "the iterator made here".into(),
        }
    }

    /// Explain where this reader began retaining the source place.
    fn origin_label(&self, source: &str) -> String {
        match &self.name {
            Some(name) => format!("`{name}` reads `{source}` from here"),
            None if self.kind == "generator expression" => {
                format!("the generator expression here reads `{source}`")
            }
            None => format!("the iterator made here reads `{source}`"),
        }
    }

    /// Explain the path-sensitive use that keeps this reader live.
    fn use_label(&self) -> String {
        match &self.name {
            Some(name) => format!("`{name}` is used again here"),
            None => format!("the {} is used again here", self.kind),
        }
    }

    /// Suggest ending the dependent use or making the list source explicit and independent.
    fn hint(&self, source: &str, ongoing: &str) -> String {
        let reader = match &self.name {
            Some(name) => format!("`{name}`"),
            None => format!("the {}", self.kind),
        };
        if self.kind == "generator expression" {
            return format!(
                "finish using {reader} before {ongoing} `{source}`, or iterate over `{source}.clone()` to use a copy"
            );
        }
        if self.kind == "borrow" {
            return format!(
                "finish using {reader} before {ongoing} `{source}`, or initialize {reader} from `{source}.clone()` when it should own an independent value"
            );
        }
        format!(
            "finish using {reader} before {ongoing} `{source}`, or write `{source}.clone().iter()` to iterate over a copy"
        )
    }

    /// Suggest transferring owned storage or cloning the source when the lazy reader itself escapes.
    fn escape_hint(&self, source: &str) -> String {
        if self.kind == "generator expression" {
            return format!(
                "move an owned list into the escaping generator, or iterate over `{source}.clone()` to give it an independent copy"
            );
        }
        format!(
            "move an owned list into the escaping iterator, or write `{source}.clone().iter()` to give it an independent copy"
        )
    }
}

/// Recover the reader's user-facing identity from the dependency used after the conflict, then its lazy origin.
fn lazy_reader(graph: &Graph, facts: &TypeCheckInfo, conflict: LoanId, used: Option<LoanId>) -> LazyReader {
    let selected = used.unwrap_or(conflict);
    let name = graph.dependent_locals.iter().find_map(|(local, dependencies)| {
        (dependencies.contains(&selected) && lazy_local(facts, local)).then(|| local.declaration_name.clone())
    });
    if name.is_none()
        && let Some(alias) = local_alias(graph, facts, selected).or_else(|| local_alias(graph, facts, conflict))
    {
        return alias;
    }
    let (kind, span) = lazy_origin(graph, facts, selected)
        .or_else(|| lazy_origin(graph, facts, conflict))
        .unwrap_or(("iterator", graph.loans[conflict.0].span));
    LazyReader { name, kind, span }
}

/// Name the local whose own borrow is the retained loan or the nearest loan it derives from, before any lazy origin.
/// A local initialized from a place borrows it (RFC 129): the reader is that local, not the expression it borrows.
fn local_alias(graph: &Graph, facts: &TypeCheckInfo, start: LoanId) -> Option<LazyReader> {
    for id in std::iter::successors(Some(start), |id| graph.loans.get(id.0).and_then(|loan| loan.parent)) {
        let loan = graph.loans.get(id.0)?;
        if let Some(local) = graph
            .local_loans
            .iter()
            .find_map(|(local, loan)| (*loan == id).then_some(local))
        {
            return Some(LazyReader {
                name: Some(local.declaration_name.clone()),
                kind: "borrow",
                span: loan.span,
            });
        }
        if lazy_kind(facts, loan).is_some() {
            return None;
        }
    }
    None
}

/// Return whether a dependent local itself is the lazy reader rather than an aggregate carrying one.
fn lazy_local(facts: &TypeCheckInfo, local: &incan_semantics_core::CanonicalSymbolId) -> bool {
    matches!(facts.resolved_write_type(local.declaration_span, &local.declaration_name),
        Some(crate::symbols::ResolvedType::Generic(name, _))
            if collections::from_str(name) == Some(CollectionTypeId::Generator)
                || incan_lang::lang::traits::from_qualified_str(name)
                    == Some(incan_lang::lang::traits::TraitId::Iterator))
}

/// Find the nearest iterator call or generator expression in a retained loan's ancestry.
fn lazy_origin(graph: &Graph, facts: &TypeCheckInfo, start: LoanId) -> Option<(&'static str, Span)> {
    let mut current = Some(start);
    while let Some(id) = current {
        let loan = graph.loans.get(id.0)?;
        if let Some(kind) = lazy_kind(facts, loan) {
            return Some((kind, loan.span));
        }
        current = loan.parent;
    }
    None
}

/// The kind of lazy reader one loan itself creates: an iterator call or a generator value.
fn lazy_kind(facts: &TypeCheckInfo, loan: &super::flow::Loan) -> Option<&'static str> {
    if super::builtins::retained_iterator_method(facts, loan.span).is_some() {
        return Some("iterator");
    }
    if matches!(facts.expr_type(loan.span),
        Some(crate::symbols::ResolvedType::Generic(name, _))
            if collections::from_str(name) == Some(CollectionTypeId::Generator))
    {
        return Some("generator expression");
    }
    facts
        .expr_type(loan.span)
        .is_some_and(|ty| ty.iterator_item_type().is_some())
        .then_some("iterator")
}

/// Render a canonical source place without reconstructing it from source spelling.
pub(super) fn display_place(place: &super::flow::Place) -> String {
    let mut value = match &place.root {
        Root::Binding(identity) => identity.declaration_name.clone(),
        Root::Temporary { .. } => "temporary".into(),
        Root::DeferredEnvironment { .. } => "generator environment".into(),
    };
    for projection in &place.projection {
        match projection {
            super::flow::Projection::Field(identity) => {
                value.push('.');
                value.push_str(&identity.declaration_name);
            }
            super::flow::Projection::Element(_) => value.push_str("[item]"),
            super::flow::Projection::TupleSlot(ordinal) => {
                value.push('.');
                value.push_str(&ordinal.to_string());
            }
        }
    }
    value
}

/// Explain the exact source grant used for permission checking. A reborrow derives access from its parent rather
/// than upgrading to its original owner's permissions; local mutability cannot grant shared storage writes.
fn permission_origin(error: CompileError, graph: &Graph, facts: &TypeCheckInfo, event: &Event) -> CompileError {
    let (place, through, request) = match event {
        Event::Borrow(id) => {
            let loan = &graph.loans[id.0];
            (
                &loan.source,
                loan.parent,
                writable_alias_hint(graph, facts, *id)
                    .unwrap_or_else(|| "Borrowing does not upgrade the source's access permission".into()),
            )
        }
        Event::Access { place, access, through } => (
            place,
            *through,
            match access {
                Access::Read => "Preserve the source's declared access permission",
                Access::Write | Access::Replace => "Writing requires a writable owner or a writable exclusive borrow",
                Access::Move => {
                    "A borrowed place does not grant ownership transfer: write `.clone()` to store a copy, or store a \
                     returned view where the store should keep the borrow"
                }
            }
            .into(),
        ),
        Event::Nothing => return error,
    };
    let error = match through {
        Some(loan) => error.with_related_span(graph.loans[loan.0].span, "access is granted by this borrow"),
        None => match &place.root {
            Root::Binding(identity) => {
                error.with_related_declaration(identity.clone(), "access is granted by this declaration")
            }
            Root::Temporary { expression, .. } | Root::DeferredEnvironment { expression, .. } => {
                error.with_related_span(*expression, "temporary storage is created here")
            }
        },
    };
    error.with_hint(request)
}

/// Name the `mut` local that would be a writable alias of a read-only binding (RFC 129), and the two spellings that
/// run: a copy of the value, or a writable source. Only a whole binding aliased by a declared local has this hint.
fn writable_alias_hint(graph: &Graph, facts: &TypeCheckInfo, borrow: LoanId) -> Option<String> {
    use incan_semantics_core::SemanticSourceTargetKind;

    let loan = graph.loans.get(borrow.0)?;
    let Root::Binding(source) = &loan.source.root else {
        return None;
    };
    if !loan.writable || !loan.source.projection.is_empty() {
        return None;
    }
    let alias = graph
        .local_loans
        .iter()
        .find_map(|(local, id)| (*id == borrow).then_some(&local.declaration_name))?;
    let name = &source.declaration_name;
    let writable = match source.kind {
        SemanticSourceTargetKind::Parameter => format!(
            "receive it writable with `def {}(mut {name}: {})`",
            graph.owner.declaration_name,
            facts.checked_signature_type_name(facts.expr_type(loan.span)?)
        ),
        SemanticSourceTargetKind::Local => format!("declare it writable with `mut {name} = ...`"),
        _ => return None,
    };
    Some(format!(
        "`mut {alias} = {name}` makes `{alias}` a writable alias of `{name}`, which is read-only here; copy the value \
         with `mut {alias} = {name}.clone()`, or {writable}"
    ))
}

/// Recover the original shared field loan only through the captured binding and its checked parent.
fn captured_shared_field_origin(
    graph: &Graph,
    facts: &TypeCheckInfo,
    child: LoanId,
    later: &DependentUse,
) -> Option<Span> {
    use incan_lang::lang::types::ownership::OwnershipMode;

    let capture = graph.loans.get(child.0)?;
    let parent_id = capture.parent?;
    let parent = graph.loans.get(parent_id.0)?;
    if later.loan != child
        || capture.kind != LoanKind::Shared
        || parent.kind != LoanKind::Shared
        || capture.writable
        || parent.writable
        || capture.source != parent.source
        || !matches!(parent.source.projection.as_slice(), [Projection::Field(_)])
    {
        return None;
    }
    graph
        .closures
        .get(&capture.span)?
        .loans
        .iter()
        .find_map(|(binding, loan)| {
            let mode = facts.protocols.explicit_local_modes.get(binding)?;
            (*loan == child
                && graph.local_loans.get(binding) == Some(&parent_id)
                && mode.owner == graph.owner
                && mode.mode == OwnershipMode::Borrowed
                && mode.annotation == binding.declaration_span
                && !mode.writable)
                .then_some(parent.span)
        })
}

/// Find one reachable dependent access that witnesses a conflicting loan's liveness. Traversal is restricted to
/// live paths and terminates across loop back-edges; reborrow accesses also keep their ancestors live.
pub(super) fn dependent_use(graph: &Graph, analysis: &Analysis, conflict: usize, loan: LoanId) -> Option<DependentUse> {
    let mut pending: VecDeque<_> = graph.nodes[conflict].successors.iter().copied().collect();
    let mut visited = BTreeSet::new();
    while let Some(index) = pending.pop_front() {
        if !visited.insert(index) || !analysis.live_before[index].contains(&loan) {
            continue;
        }
        let node = &graph.nodes[index];
        if let Event::Access {
            through: Some(used), ..
        } = node.event
        {
            let mut ancestor = Some(used);
            while let Some(id) = ancestor {
                if id == loan {
                    return Some(DependentUse {
                        span: node.span,
                        loan: used,
                        holder: None,
                    });
                }
                ancestor = graph.loans[id.0].parent;
            }
        }
        let place = match &node.event {
            Event::Access { place, .. } => Some(place),
            Event::Borrow(used) => graph.loans.get(used.0).map(|loan| &loan.source),
            Event::Nothing => None,
        };
        if let Some(Root::Binding(holder)) = place.map(|place| &place.root)
            && let Some(loans) = analysis.held_before.get(index).and_then(|held| held.get(holder))
        {
            for &used in loans {
                let mut ancestor = Some(used);
                while let Some(id) = ancestor {
                    if id == loan {
                        return Some(DependentUse {
                            span: node.span,
                            loan: used,
                            holder: Some(holder.clone()),
                        });
                    }
                    ancestor = graph.loans[id.0].parent;
                }
            }
        }
        pending.extend(node.successors.iter().copied());
    }
    None
}

/// One later access and the exact retained loan through which it reads.
pub(super) struct DependentUse {
    pub(super) span: Span,
    loan: LoanId,
    holder: Option<incan_semantics_core::CanonicalSymbolId>,
}

/// The local partial that holds a loan of one of its presets or its receiver, and that preset's source span. The
/// partial's local keeps the loan, or one taken from it, as a dependent local or as its declared loan. The preset is
/// the lent one inside the partial whose own read names the borrowed place, or the only lent one there.
fn partial_loan(
    graph: &Graph,
    facts: &TypeCheckInfo,
    loan: LoanId,
) -> Option<(incan_semantics_core::CanonicalSymbolId, Span)> {
    let held = graph.loans.get(loan.0)?;
    let keeps = |kept: LoanId| keeps_loan(graph, kept, loan);
    let holder = graph
        .dependent_locals
        .iter()
        .find_map(|(local, loans)| loans.iter().any(|&kept| keeps(kept)).then(|| local.clone()))
        .or_else(|| {
            graph
                .local_loans
                .iter()
                .find_map(|(local, &kept)| keeps(kept).then(|| local.clone()))
        })?;
    let lent = facts
        .expressions
        .local_partial_presets
        .iter()
        .filter(|(span, hold)| hold.lends() && held.span.start <= span.start && span.end <= held.span.end)
        .map(|(span, _)| *span)
        .collect::<Vec<_>>();
    let named = lent.iter().copied().find(|span| {
        graph.nodes.iter().any(|node| {
            node.span == *span
                && match &node.event {
                    Event::Access { place, .. } => place.root == held.source.root,
                    Event::Borrow(read) => graph.loans[read.0].source.root == held.source.root,
                    Event::Nothing => false,
                }
        })
    });
    let preset = match (named, lent.as_slice()) {
        (Some(span), _) => span,
        (None, [only]) => *only,
        _ => return None,
    };
    Some((holder, preset))
}

/// Refuse a change of a place a local partial borrows while the partial may still be called (RFC 154: a preset is a
/// capture, and a borrowed capture cannot change while its callable is live). The error names the partial, the place
/// and the line that changes it, and shows both ways out in the program's own words: a copy written at the preset,
/// which the partial then owns, or the change moved after the partial's last call.
fn partial_conflict(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
    conflict: usize,
    loan: LoanId,
) -> Option<CompileError> {
    let (holder, preset) = partial_loan(graph, facts, loan)?;
    let place = display_place(&graph.loans[loan.0].source);
    let partial = &holder.declaration_name;
    let operation = &graph.nodes[conflict];
    let verb = match operation.event {
        Event::Access {
            access: Access::Move, ..
        } => "moves",
        Event::Access {
            access: Access::Read, ..
        } => "is read",
        _ => "changes",
    };
    let held = if graph.loans[loan.0].kind == LoanKind::Exclusive {
        "holds"
    } else {
        "borrows"
    };
    let mut error = CompileError::type_error(
        format!("`{place}` {verb} here while the partial `{partial}` {held} it"),
        operation.span,
    )
    .with_stable_code("INCAN-T0126")
    .with_related_span(
        preset,
        format!("`{partial}` {held} `{place}` here; `{place}.clone()` here keeps a copy of the old value instead"),
    );
    if let Some(use_) = dependent_use(graph, analysis, conflict, loan) {
        error = error.with_related_span(use_.span, format!("`{partial}` is called again here"));
    }
    Some(error.with_hint(format!(
        "Write `{place}.clone()` in the partial to keep the old value, or change `{place}` after the last call of \
         `{partial}`"
    )))
}

/// Whether `kept` is `loan` or a loan taken from it.
fn keeps_loan(graph: &Graph, kept: LoanId, loan: LoanId) -> bool {
    let mut current = Some(kept);
    while let Some(id) = current {
        if id == loan {
            return true;
        }
        current = graph.loans.get(id.0).and_then(|kept| kept.parent);
    }
    false
}

/// The local bound to the entry a `setdefault` call selects, when it holds `loan` or a loan taken from it.
fn entry_loan(graph: &Graph, facts: &TypeCheckInfo, loan: LoanId) -> Option<incan_semantics_core::CanonicalSymbolId> {
    let held = graph.loans.get(loan.0)?;
    if !super::builtins::selects_dictionary_entry(facts, held.span) {
        return None;
    }
    graph
        .local_loans
        .iter()
        .find_map(|(local, &kept)| keeps_loan(graph, kept, loan).then(|| local.clone()))
}

/// Refuse a use of a dict while a local bound to one of its `setdefault` entries may still be used. The entry holds
/// the dict exclusively, because the call may insert into it, so the dict is neither copied nor read until the
/// entry's last use. The error names the entry and the dict and shows both ways out: use the entry for the last time
/// first, or read the value again through the dict after the change.
fn entry_conflict(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
    conflict: usize,
    loan: LoanId,
) -> Option<CompileError> {
    let holder = entry_loan(graph, facts, loan)?;
    let entry = &holder.declaration_name;
    let operation = &graph.nodes[conflict];
    let (dict, verb) = match &operation.event {
        Event::Access { place, access, .. } => (
            display_place(place),
            match access {
                Access::Move => "moves",
                Access::Read => "is read",
                _ => "changes",
            },
        ),
        _ => (display_place(&graph.loans[loan.0].source), "is used"),
    };
    let mut error = CompileError::type_error(
        format!("`{dict}` {verb} here while `{entry}`, an entry of it from `setdefault`, is still used"),
        operation.span,
    )
    .with_stable_code("INCAN-T0126")
    .with_related_span(
        graph.loans[loan.0].span,
        format!("`{entry}` holds `{dict}` from here, because `setdefault` may insert into it"),
    );
    if let Some(use_) = dependent_use(graph, analysis, conflict, loan) {
        error = error.with_related_span(use_.span, format!("`{entry}` is used again here"));
    }
    Some(error.with_hint(format!(
        "Use `{entry}` for the last time before this line, or read the value again with `{dict}[key]` after it"
    )))
}

/// Whether a graph node is the move of a local partial's preset into a partial whose target keeps it.
pub(super) fn partial_kept_preset(graph: &Graph, node: usize, facts: &TypeCheckInfo) -> bool {
    graph.nodes.get(node).is_some_and(|node| {
        facts.expressions.local_partial_presets.get(&node.span)
            == Some(&crate::typechecker::type_info::PresetHold::Kept)
    })
}

/// Use the ordinary transfer diagnostic for both direct owners and captures passed on with their environment.
fn moved_storage_diagnostic<'a>(
    mut error: CompileError,
    graph: &Graph,
    facts: &'a TypeCheckInfo,
    origin: usize,
    operation: &Event,
    fields: &mut CaptureFields<'a>,
) -> CompileError {
    if let Some((span, closure, capture)) = moved_capture(graph, origin) {
        let name = &capture.declaration_name;
        let closure = closure.local.as_ref().map_or_else(
            || "this closure".to_owned(),
            |local| format!("closure `{}`", local.declaration_name),
        );
        let transferred = fields.entry(span).or_insert_with(|| {
            facts
                .closure_transfer_places(span)
                .filter_map(|place| match &place.root {
                    Root::Binding(identity) => Some((identity, place)),
                    _ => None,
                })
                .collect()
        });
        let returned = transferred
            .get(capture)
            .map_or_else(|| name.clone(), |place| display_place(place));
        error.message = format!("Capture `{name}` may already have been moved into {closure} before this use");
        return error
            .with_related_span(
                span,
                format!("ownership transferred here: {closure} takes capture `{name}` when it is created"),
            )
            .with_hint(format!(
                "Use `{name}` before constructing the Callable. When cloning is supported, bind \
                 `{returned}.clone()` before construction and capture that independent binding instead"
            ));
    }
    let label = match operation {
        Event::Access {
            place: Place {
                root: Root::Binding(identity),
                ..
            },
            ..
        } => {
            format!("ownership transferred here for '{}'", identity.declaration_name)
        }
        _ => "ownership transferred here".into(),
    };
    error
        .with_related_span(graph.nodes[origin].span, label)
        .with_hint("Use the value before transferring it, or reinitialize the moved place before using it. To keep independent values when cloning is supported, write an explicit `.clone()` before the transfer")
}

/// Label an already validated construction move through its exact closure record. The access event establishes
/// the transfer; the span selects its diagnostic context. A later environment pass keeps its invocation diagnostic.
fn moved_capture(graph: &Graph, origin: usize) -> Option<(Span, &super::flow::ClosureCaptures, &CanonicalSymbolId)> {
    let node = graph.nodes.get(origin)?;
    let Event::Access {
        place: Place {
            root: Root::Binding(capture),
            ..
        },
        access: Access::Move,
        through: None,
    } = &node.event
    else {
        return None;
    };
    let closure = graph.closures.get(&node.span)?;
    Some((node.span, closure, capture))
}
