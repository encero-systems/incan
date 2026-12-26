//! Ownership graph primitive adapter for the Incan record grammar. Source handles are rebound, never replayed as
//! offsets.

use super::types::next;
use super::{NodeBindingError, Positions, Span, rust_members};
use crate::typechecker::ownership_contracts::flow::{
    Access, ClosureCaptures, Event, Graph, InputEvaluation, Invocation, InvocationArgument, Loan, LoanId, LoanKind,
    MutationBody, Node, OperandDependency, OperationInputs, OwnedInitialization, Permission, Place, Projection, Root,
};
use crate::typechecker::ownership_contracts::native::native_callee;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess, SymbolOrigin};
use std::collections::{BTreeMap, BTreeSet};

/// The prefix of a callee key that names a Rust item instead of a declaration; no declaration kind is spelled so.
const NATIVE_CALLEE: &str = "native-call:";

/// Append a source anchor selected by the authenticated callable's structural binding map.
pub(super) fn anchor(positions: &Positions, span: HirSourceSpan) -> Result<String, NodeBindingError> {
    positions
        .nodes
        .anchor(Span {
            start: span.start,
            end: span.end,
            expansion: span.expansion,
        })
        .map(|anchor| anchor.path)
}

/// Encode a checked place root without replacing temporaries by invented declarations.
fn root(positions: &Positions, value: &Root, fields: &mut Vec<String>) -> Result<(), NodeBindingError> {
    match value {
        Root::Binding(identity) => fields.extend(["binding".into(), positions.identity(identity)?]),
        Root::DeferredEnvironment { .. } => {
            return Err(NodeBindingError::Unsupported("revision-local deferred environment"));
        }
        Root::Temporary {
            owner,
            expression,
            invocation,
        } => fields.extend([
            "temporary".into(),
            positions.identity(owner)?,
            anchor(positions, *expression)?,
            anchor(positions, *invocation)?,
        ]),
    }
    Ok(())
}

/// Encode place projections in source order using the owning graph's schema.
fn place(
    positions: &Positions,
    value: &Place,
    tuple_slots: bool,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    root(positions, &value.root, fields)?;
    fields.push(value.projection.len().to_string());
    for item in &value.projection {
        match item {
            Projection::Field(identity) => fields.extend(["field".into(), positions.field_identity(identity)?]),
            Projection::Element(span) => fields.extend(["element".into(), anchor(positions, *span)?]),
            Projection::TupleSlot(slot) if tuple_slots && *slot < 100_000 => {
                fields.extend(["tuple-slot".into(), slot.to_string()]);
            }
            Projection::TupleSlot(_) => {
                return Err(NodeBindingError::Unsupported("tuple-slot record emission"));
            }
        }
    }
    Ok(())
}

/// Preserve the distinction between absent dependencies and graph-local loan identifiers.
fn loan_option(value: Option<LoanId>, fields: &mut Vec<String>) {
    match value {
        Some(loan) => fields.extend(["some".into(), loan.0.to_string()]),
        None => fields.push("none".into()),
    }
}

/// Retain exact producer-linked evaluation boundaries and source access; restoration never rediscovers them.
fn input_evaluation(value: &InputEvaluation, fields: &mut Vec<String>) {
    fields.extend([value.start_node.to_string(), value.end_node.to_string()]);
    match value.source_node {
        Some(node) => fields.extend(["some".into(), node.to_string()]),
        None => fields.push("none".into()),
    }
}

/// Frame map keys unambiguously using UTF-8 byte lengths, independently of current native identity ordering.
pub(super) fn canonical_key(values: &[String]) -> String {
    values.iter().map(|value| format!("{}:{value}", value.len())).collect()
}

/// Emit map entries in the same portable order that the Incan grammar and native rebinder require.
pub(super) fn ordered_fields(
    mut entries: Vec<(String, Vec<String>)>,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    fields.push(entries.len().to_string());
    let mut previous = String::new();
    for (key, row) in entries {
        if key <= previous {
            return Err(NodeBindingError::InvalidField("duplicate ownership map key".into()));
        }
        previous = key;
        fields.extend(row);
    }
    Ok(())
}

/// Require exact canonical order before current handles normalize the persisted map into native collections.
pub(super) fn ordered_key(previous: &mut String, before: &[String], remaining: usize) -> Result<(), NodeBindingError> {
    let consumed = before
        .len()
        .checked_sub(remaining)
        .ok_or(NodeBindingError::MissingNode)?;
    let key = canonical_key(&before[..consumed]);
    if key <= *previous {
        return Err(NodeBindingError::InvalidField(
            "noncanonical ownership map order".into(),
        ));
    }
    *previous = key;
    Ok(())
}

/// Ownership graph record layout for closure captures.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CaptureLayout {
    Local,
    Inline,
    Snapshots,
}

impl CaptureLayout {
    /// Select the smallest layout that retains every checked capture and its potential ownership.
    pub(super) fn for_graph(graph: &Graph) -> Self {
        if graph
            .closures
            .values()
            .any(|capture| !capture.snapshot_candidates.is_empty())
        {
            Self::Snapshots
        } else if graph.closures.values().any(|capture| capture.local.is_none()) {
            Self::Inline
        } else {
            Self::Local
        }
    }
}

/// Each closure's captures, retained loans and capture reads. The inline schema distinguishes a local destination
/// from an invocation-bounded literal, whose captures are retained without a destination.
fn closures(
    positions: &Positions,
    graph: &Graph,
    capture_layout: CaptureLayout,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    let mut closures = Vec::new();
    for (span, closure) in &graph.closures {
        let mut row = vec![anchor(positions, *span)?];
        let key = canonical_key(&row);
        match &closure.local {
            Some(local) => {
                if capture_layout != CaptureLayout::Local {
                    row.push("some".into());
                }
                row.push(positions.identity(local)?);
            }
            None if capture_layout != CaptureLayout::Local => row.push("none".into()),
            None => {
                return Err(NodeBindingError::Unsupported("inline closure capture record"));
            }
        }
        row.push(closure.captures.len().to_string());
        for capture in &closure.captures {
            row.push(positions.identity(capture)?);
        }
        row.push(closure.loans.len().to_string());
        for (capture, loan) in &closure.loans {
            row.extend([positions.identity(capture)?, loan.0.to_string()]);
        }
        row.push(closure.reads.len().to_string());
        for (capture, read) in &closure.reads {
            row.extend([positions.identity(capture)?, read.to_string()]);
        }
        if capture_layout == CaptureLayout::Snapshots {
            row.push(closure.snapshot_candidates.len().to_string());
            row.extend(closure.snapshot_candidates.iter().map(|loan| loan.0.to_string()));
        }
        closures.push((key, row));
    }
    ordered_fields(closures, fields)
}

/// Convert the complete graph to bounded record primitives; liveness is recomputed from these exact facts on restore.
pub(super) fn project(
    positions: &Positions,
    graph: &Graph,
    tuple_slots: bool,
    capture_layout: CaptureLayout,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    fields.extend([positions.identity(&graph.owner)?, graph.entry.to_string()]);
    let mut permissions = Vec::new();
    for (storage, permission) in &graph.permissions {
        let mut row = Vec::new();
        root(positions, storage, &mut row)?;
        let key = canonical_key(&row);
        row.extend([
            permission.exclusive.to_string(),
            permission.writable.to_string(),
            permission.transferable.to_string(),
            permission.caller_visible.to_string(),
        ]);
        permissions.push((key, row));
    }
    ordered_fields(permissions, fields)?;
    fields.push(graph.loans.len().to_string());
    for loan in &graph.loans {
        place(positions, &loan.source, tuple_slots, fields)?;
        fields.push(
            match loan.kind {
                LoanKind::Shared => "shared",
                LoanKind::Exclusive => "exclusive",
            }
            .into(),
        );
        fields.push(loan.writable.to_string());
        loan_option(loan.parent, fields);
        fields.push(anchor(positions, loan.span)?);
    }
    let mut locals = Vec::new();
    for (local, loan) in &graph.local_loans {
        let mut row = vec![positions.identity(local)?];
        let key = canonical_key(&row);
        row.push(loan.0.to_string());
        locals.push((key, row));
    }
    ordered_fields(locals, fields)?;
    let mut dependent = Vec::new();
    for (local, loans) in &graph.dependent_locals {
        let mut row = vec![positions.identity(local)?];
        let key = canonical_key(&row);
        row.push(loans.len().to_string());
        row.extend(loans.iter().map(|loan| loan.0.to_string()));
        dependent.push((key, row));
    }
    ordered_fields(dependent, fields)?;
    fields.push(graph.dependent_values.len().to_string());
    for span in &graph.dependent_values {
        fields.push(anchor(positions, *span)?);
    }
    let mut owned = Vec::new();
    for (destination, initializer) in &graph.owned_locals {
        let mut row = vec![positions.identity(destination)?];
        let key = canonical_key(&row);
        row.push(anchor(positions, initializer.initializer)?);
        match &initializer.source {
            Some(source) => {
                row.push("some".into());
                place(positions, source, tuple_slots, &mut row)?;
            }
            None => row.push("none".into()),
        }
        match initializer.access_node {
            Some(node) => row.extend(["some".into(), node.to_string()]),
            None => row.push("none".into()),
        }
        owned.push((key, row));
    }
    ordered_fields(owned, fields)?;
    let mut operations = Vec::new();
    for (span, operation) in &graph.operations {
        let mut row = vec![anchor(positions, *span)?];
        let key = canonical_key(&row);
        row.push(operation.completion_node.to_string());
        row.push(operation.operands.len().to_string());
        for operand in &operation.operands {
            row.push(anchor(positions, operand.operand)?);
            place(positions, &operand.source, tuple_slots, &mut row)?;
            row.push(operand.loan.0.to_string());
            row.push(operand.final_access.to_string());
        }
        operations.push((key, row));
    }
    ordered_fields(operations, fields)?;
    let mut invocations = Vec::new();
    for (span, invocation) in &graph.invocations {
        let mut row = vec![anchor(positions, *span)?];
        let key = canonical_key(&row);
        row.push(callee_key(positions, *span, &invocation.callee)?);
        invocation_fields(positions, invocation, tuple_slots, &mut row)?;
        invocations.push((key, row));
    }
    ordered_fields(invocations, fields)?;
    closures(positions, graph, capture_layout, fields)?;
    fields.push(graph.nodes.len().to_string());
    node_fields(positions, &graph.nodes, tuple_slots, fields)?;
    Ok(())
}

/// Key an invocation's callee. A native callee is no declaration a record can bind: its key names the Rust item, and
/// the restored call at this site must have selected the same one.
fn callee_key(
    positions: &Positions,
    site: HirSourceSpan,
    callee: &CanonicalSymbolId,
) -> Result<String, NodeBindingError> {
    if let SymbolOrigin::RustCrate(segments) = &callee.origin {
        let path = segments.join("::");
        if native_callee(&path, site).as_ref() == Some(callee) {
            return Ok(format!("{NATIVE_CALLEE}{path}"));
        }
    }
    positions.identity(callee)
}

/// One invocation's result requirement, receiver, arguments and completion, after its span and callee.
fn invocation_fields(
    positions: &Positions,
    invocation: &Invocation,
    tuple_slots: bool,
    row: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    match &invocation.result_requirement {
        Some(ty) => {
            row.push("some".into());
            super::types::type_fields(ty, row)?;
        }
        None => row.push("none".into()),
    }
    loan_option(invocation.receiver, row);
    row.push(invocation.receiver_owned.to_string());
    match &invocation.receiver_source {
        Some(source) => {
            row.push("some".into());
            place(positions, source, tuple_slots, row)?;
        }
        None => row.push("none".into()),
    }
    row.push(invocation.receiver_dependencies.len().to_string());
    row.extend(invocation.receiver_dependencies.iter().map(|loan| loan.0.to_string()));
    row.push(invocation.arguments.len().to_string());
    for argument in &invocation.arguments {
        row.extend([
            anchor(positions, argument.span)?,
            argument.slot.to_string(),
            argument.written_position.to_string(),
            match argument.access {
                IncanInputAccess::Inferred => "inferred",
                IncanInputAccess::InferredShared => "inferred_shared",
                IncanInputAccess::Shared => "shared",
                IncanInputAccess::Exclusive => "exclusive",
                IncanInputAccess::Owned => "owned",
            }
            .into(),
        ]);
        loan_option(argument.loan, row);
        match &argument.source {
            Some(source) => {
                row.push("some".into());
                place(positions, source, tuple_slots, row)?;
            }
            None => row.push("none".into()),
        }
        row.push(argument.closed_enum_parameter_observer.to_string());
        input_evaluation(&argument.evaluation, row);
    }
    match &invocation.receiver_evaluation {
        Some(evaluation) => {
            row.push("some".into());
            input_evaluation(evaluation, row);
        }
        None => row.push("none".into()),
    }
    row.push(invocation.completion_node.to_string());
    row.push(invocation.final_accesses.len().to_string());
    row.extend(invocation.final_accesses.iter().map(usize::to_string));
    Ok(())
}

/// The recorded spelling of an event's effect on its place.
pub(super) fn access_name(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
        Access::Move => "move",
        Access::Replace => "replace",
    }
}

/// Each flow node's event, successors and anchor.
fn node_fields(
    positions: &Positions,
    nodes: &[Node],
    tuple_slots: bool,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    for node in nodes {
        match &node.event {
            Event::Nothing => fields.push("nothing".into()),
            Event::Borrow(loan) => fields.extend(["borrow".into(), loan.0.to_string()]),
            Event::Access {
                place: source,
                access,
                through,
            } => {
                fields.push("access".into());
                place(positions, source, tuple_slots, fields)?;
                fields.push(access_name(*access).into());
                loan_option(*through, fields);
            }
        }
        fields.push(node.successors.len().to_string());
        fields.extend(node.successors.iter().map(usize::to_string));
        fields.push(anchor(positions, node.span)?);
    }
    Ok(())
}

/// Primitive cursor; bounds are checked before allocation and handles resolve only in the current owner's map.
pub(super) struct Reader<'a> {
    pub positions: &'a Positions<'a>,
    pub values: std::slice::Iter<'a, String>,
    graph_schema: usize,
}

impl<'a> Reader<'a> {
    /// Start a field reader before its graph grammar has been selected.
    pub fn new(positions: &'a Positions, values: &'a [String]) -> Self {
        Self {
            positions,
            values: values.iter(),
            graph_schema: 0,
        }
    }

    /// Read an exact grammar token, rejecting truncation.
    pub fn token(&mut self) -> Result<&str, NodeBindingError> {
        next(&mut self.values)
    }
    /// Decode canonical decimal syntax independently of machine parse permissiveness.
    pub fn number(&mut self) -> Result<usize, NodeBindingError> {
        let text = self.token()?;
        let number = text.parse::<usize>().map_err(|_| NodeBindingError::MissingNode)?;
        if number.to_string() != text {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(number)
    }
    /// Bound collection lengths by the remaining record fields before constructing native containers.
    pub fn count(&mut self) -> Result<usize, NodeBindingError> {
        let size = self.number()?;
        if size > self.values.len() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(size)
    }
    /// Decode a literal permission bit; no string truthiness is permitted.
    pub fn boolean(&mut self) -> Result<bool, NodeBindingError> {
        match self.token()? {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// Rebind a canonical declaration rather than recovering identity from its display name.
    pub fn identity(&mut self) -> Result<CanonicalSymbolId, NodeBindingError> {
        let key = next(&mut self.values)?;
        self.bound(key)
    }
    /// The declaration a key names. A builtin type's method has no declaration to bind: the compiler's own registry
    /// supplies it.
    fn bound(&self, key: &str) -> Result<CanonicalSymbolId, NodeBindingError> {
        self.positions
            .canonical(key)
            .or_else(|error| super::registry_method(key).ok_or(error))
    }
    /// Rebind a field a place goes through: a declared field, or the public field of a Rust type.
    fn field(&mut self) -> Result<CanonicalSymbolId, NodeBindingError> {
        let key = next(&mut self.values)?;
        rust_members::bound_field(self.positions.checker, key).map_or_else(|| self.positions.canonical(key), Ok)
    }
    /// Read the effect an event has on its place.
    pub(super) fn access(&mut self) -> Result<Access, NodeBindingError> {
        match self.token()? {
            "read" => Ok(Access::Read),
            "write" => Ok(Access::Write),
            "move" => Ok(Access::Move),
            "replace" => Ok(Access::Replace),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// Resolve a source anchor against current syntax, including expansion provenance.
    pub fn span(&mut self) -> Result<Span, NodeBindingError> {
        self.positions.span(next(&mut self.values)?)
    }
    /// Convert an anchored current span to the graph's shared semantic span representation.
    pub(super) fn semantic_span(&mut self) -> Result<HirSourceSpan, NodeBindingError> {
        let span = self.span()?;
        Ok(HirSourceSpan {
            start: span.start,
            end: span.end,
            expansion: span.expansion,
        })
    }
    /// Preserve missing loan dependencies independently of zero-valued loan identifiers.
    fn loan_option(&mut self) -> Result<Option<LoanId>, NodeBindingError> {
        match self.token()? {
            "none" => Ok(None),
            "some" => Ok(Some(LoanId(self.number()?))),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// Reconstruct only the two admitted storage-root forms.
    fn root(&mut self) -> Result<Root, NodeBindingError> {
        match self.token()? {
            "binding" => Ok(Root::Binding(self.identity()?)),
            "temporary" => Ok(Root::Temporary {
                owner: self.identity()?,
                expression: self.semantic_span()?,
                invocation: self.semantic_span()?,
            }),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// Reconstruct a place with named fields, dynamic element origins and v6 tuple ordinals.
    fn place(&mut self) -> Result<Place, NodeBindingError> {
        let root = self.root()?;
        let size = self.count()?;
        let mut projection = Vec::new();
        let tuple_slots = self.graph_schema >= 6;
        for _ in 0..size {
            projection.push(match self.token()? {
                "field" => Projection::Field(self.field()?),
                "element" => Projection::Element(self.semantic_span()?),
                "tuple-slot" if tuple_slots => Projection::TupleSlot(self.tuple_ordinal()?),
                _ => return Err(NodeBindingError::MissingNode),
            });
        }
        Ok(Place { root, projection })
    }
    /// Decode the canonical five-digit tuple ordinal used by native input records.
    pub(super) fn tuple_ordinal(&mut self) -> Result<usize, NodeBindingError> {
        let ordinal = self.number()?;
        (ordinal < 100_000)
            .then_some(ordinal)
            .ok_or(NodeBindingError::MissingNode)
    }
    /// Restore explicit graph-local links without substituting current analysis or source-span guesses.
    fn input_evaluation(&mut self) -> Result<InputEvaluation, NodeBindingError> {
        let start_node = self.number()?;
        let end_node = self.number()?;
        let source_node = match self.token()? {
            "none" => None,
            "some" => Some(self.number()?),
            _ => return Err(NodeBindingError::MissingNode),
        };
        Ok(InputEvaluation {
            start_node,
            end_node,
            source_node,
        })
    }

    /// Restore the full graph without consulting checked current-state payloads. The caller must run analysis.
    ///
    /// The record holds the graph's sections in this order, each a count-prefixed run its own reader decodes.
    pub(super) fn graph(&mut self, schema: usize, capture_layout: CaptureLayout) -> Result<Graph, NodeBindingError> {
        self.graph_schema = schema;
        let graph = Graph {
            owner: self.identity()?,
            entry: self.number()?,
            permissions: self.ordered_map(Self::root, Self::permission)?,
            loans: self.list(Self::loan)?,
            direct_iteration_loans: BTreeSet::new(),
            item_taking_loops: BTreeMap::new(),
            taking_moves: BTreeMap::new(),
            dictionary_lookups: BTreeMap::new(),
            local_loans: self.ordered_map(Self::identity, |reader| Ok(LoanId(reader.number()?)))?,
            ordinary_place_aliases: schema >= 9,
            pending_alias_accesses: Vec::new(),
            place_binding_read_only_indices: BTreeMap::new(),
            prospective_store_reads: BTreeSet::new(),
            builtin_store_reads: BTreeSet::new(),
            copyable_moves: BTreeSet::new(),
            copy_holder_loans: BTreeSet::new(),
            pattern_reads: BTreeMap::new(),
            dependent_locals: self.ordered_map(Self::identity, Self::loan_ids)?,
            held: BTreeMap::new(),
            lazy_escapes: Vec::new(),
            dependent_values: self.span_set()?,
            owned_locals: self.ordered_map(Self::identity, Self::owned_initialization)?,
            // The graph's `value-uses` row names nodes, so it restores after them.
            value_uses: BTreeMap::new(),
            operations: self.ordered_map(Self::semantic_span, Self::operation)?,
            invocations: self.invocations(schema)?,
            closures: self.ordered_map(Self::semantic_span, |reader| reader.closure(capture_layout))?,
            mutation: MutationBody::default(),
            nodes: self.list(Self::node)?,
        };
        if CaptureLayout::for_graph(&graph) != capture_layout {
            return Err(NodeBindingError::InvalidField(
                "noncanonical closure capture record layout".into(),
            ));
        }
        Ok(graph)
    }
    /// A count-prefixed map whose keys arrive in strictly increasing canonical order; a repeated key is refused.
    fn ordered_map<K: Ord, V>(
        &mut self,
        mut key: impl FnMut(&mut Self) -> Result<K, NodeBindingError>,
        mut value: impl FnMut(&mut Self) -> Result<V, NodeBindingError>,
    ) -> Result<BTreeMap<K, V>, NodeBindingError> {
        let mut map = BTreeMap::new();
        let mut previous = String::new();
        for _ in 0..self.count()? {
            let before = self.values.as_slice();
            let entry = key(self)?;
            ordered_key(&mut previous, before, self.values.len())?;
            if map.insert(entry, value(self)?).is_some() {
                return Err(NodeBindingError::MissingNode);
            }
        }
        Ok(map)
    }
    /// A count-prefixed list.
    fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T, NodeBindingError>,
    ) -> Result<Vec<T>, NodeBindingError> {
        let mut items = Vec::new();
        for _ in 0..self.count()? {
            items.push(item(self)?);
        }
        Ok(items)
    }
    /// A count-prefixed set of graph-local loan identifiers retained in source order.
    fn loan_ids(&mut self) -> Result<Vec<LoanId>, NodeBindingError> {
        self.list(|reader| Ok(LoanId(reader.number()?)))
    }
    /// A canonical count-prefixed set of aggregate source spans.
    fn span_set(&mut self) -> Result<BTreeSet<HirSourceSpan>, NodeBindingError> {
        let spans = self.list(Self::semantic_span)?;
        let set = spans.iter().copied().collect::<BTreeSet<_>>();
        if set.len() != spans.len() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(set)
    }
    /// An item written after `some`, or nothing after `none`.
    pub fn optional<T>(
        &mut self,
        item: impl FnOnce(&mut Self) -> Result<T, NodeBindingError>,
    ) -> Result<Option<T>, NodeBindingError> {
        match self.token()? {
            "none" => Ok(None),
            "some" => item(self).map(Some),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// A storage root's permission: whether it is exclusive, writable, transferable and visible to the caller.
    fn permission(&mut self) -> Result<Permission, NodeBindingError> {
        Ok(Permission {
            exclusive: self.boolean()?,
            writable: self.boolean()?,
            transferable: self.boolean()?,
            caller_visible: self.boolean()?,
        })
    }
    /// A loan of a source place: its kind, whether it is writable, its parent loan and its span.
    fn loan(&mut self) -> Result<Loan, NodeBindingError> {
        Ok(Loan {
            source: self.place()?,
            kind: match self.token()? {
                "shared" => LoanKind::Shared,
                "exclusive" => LoanKind::Exclusive,
                _ => return Err(NodeBindingError::MissingNode),
            },
            writable: self.boolean()?,
            parent: self.loan_option()?,
            span: self.semantic_span()?,
        })
    }
    /// An owned local's initialization: its span, the place it was transferred from and the node that reads it.
    fn owned_initialization(&mut self) -> Result<OwnedInitialization, NodeBindingError> {
        Ok(OwnedInitialization {
            initializer: self.semantic_span()?,
            source: self.optional(Self::place)?,
            access_node: self.optional(Self::number)?,
        })
    }
    /// An operation's inputs: the node that completes it and each operand's dependency.
    fn operation(&mut self) -> Result<OperationInputs, NodeBindingError> {
        Ok(OperationInputs {
            completion_node: self.number()?,
            operands: self.list(Self::operand)?,
        })
    }
    /// An operand's dependency: its span, its source place, its loan and the node of its final access.
    fn operand(&mut self) -> Result<OperandDependency, NodeBindingError> {
        Ok(OperandDependency {
            operand: self.semantic_span()?,
            source: self.place()?,
            loan: LoanId(self.number()?),
            final_access: self.number()?,
        })
    }
    /// Every invocation at its call site, which a native callee is anchored to.
    fn invocations(&mut self, schema: usize) -> Result<BTreeMap<HirSourceSpan, Invocation>, NodeBindingError> {
        let site = std::cell::Cell::new(HirSourceSpan::new(0, 0));
        self.ordered_map(
            |reader| {
                let span = reader.semantic_span()?;
                site.set(span);
                Ok(span)
            },
            |reader| reader.invocation(site.get(), schema),
        )
    }
    /// The callee of the invocation at `site`: a native call's Rust item, or a bound declaration.
    fn callee(&mut self, site: HirSourceSpan) -> Result<CanonicalSymbolId, NodeBindingError> {
        let key = next(&mut self.values)?;
        match key.strip_prefix(NATIVE_CALLEE) {
            Some(path) => native_callee(path, site).ok_or(NodeBindingError::MissingNode),
            None => self.bound(key),
        }
    }
    /// An invocation: its callee, receiver loan and arguments, then how its receiver is evaluated, the node that
    /// completes it and the nodes of its final accesses.
    fn invocation(&mut self, site: HirSourceSpan, schema: usize) -> Result<Invocation, NodeBindingError> {
        Ok(Invocation {
            callee: self.callee(site)?,
            result_requirement: if schema >= 3 {
                match super::types::next(&mut self.values)? {
                    "none" => None,
                    "some" => Some(super::types::read_type(&mut self.values)?),
                    _ => return Err(NodeBindingError::Unsupported("result requirement tag")),
                }
            } else {
                None
            },
            receiver: self.loan_option()?,
            receiver_owned: self.boolean()?,
            receiver_source: self.optional(Self::place)?,
            receiver_dependencies: if schema >= 2 { self.loan_ids()? } else { Vec::new() },
            arguments: self.list(|reader| reader.invocation_argument(schema))?,
            receiver_evaluation: self.optional(Self::input_evaluation)?,
            completion_node: self.number()?,
            final_accesses: self.list(Self::number)?,
        })
    }
    /// An invocation argument: its span, slot, written position, access, loan, source place and evaluation.
    fn invocation_argument(&mut self, schema: usize) -> Result<InvocationArgument, NodeBindingError> {
        Ok(InvocationArgument {
            span: self.semantic_span()?,
            slot: self.number()?,
            written_position: self.number()?,
            access: self.input_access()?,
            loan: self.loan_option()?,
            source: self.optional(Self::place)?,
            closed_enum_parameter_observer: if schema >= 4 { self.boolean()? } else { false },
            evaluation: self.input_evaluation()?,
            // The prospective writer emitted these dependencies as invocation-final read events.
            dependencies: Vec::new(),
        })
    }
    /// Restore a closure's optional destination and exact capture links without reclassifying its access.
    fn closure(&mut self, capture_layout: CaptureLayout) -> Result<ClosureCaptures, NodeBindingError> {
        Ok(ClosureCaptures {
            local: if capture_layout != CaptureLayout::Local {
                self.optional(Self::identity)?
            } else {
                Some(self.identity()?)
            },
            captures: self.list(Self::identity)?,
            loans: self.list(Self::closure_loan)?,
            reads: self.list(Self::closure_read)?,
            snapshot_candidates: if capture_layout == CaptureLayout::Snapshots {
                self.loan_ids()?
            } else {
                Vec::new()
            },
        })
    }
    /// A borrowed closure capture's canonical declaration and retained loan.
    fn closure_loan(&mut self) -> Result<(CanonicalSymbolId, LoanId), NodeBindingError> {
        Ok((self.identity()?, LoanId(self.number()?)))
    }
    /// A Copy closure capture's canonical declaration and source access node.
    fn closure_read(&mut self) -> Result<(CanonicalSymbolId, usize), NodeBindingError> {
        Ok((self.identity()?, self.number()?))
    }
    /// An argument's access mode as the callee declares it.
    fn input_access(&mut self) -> Result<IncanInputAccess, NodeBindingError> {
        match self.token()? {
            "inferred" => Ok(IncanInputAccess::Inferred),
            "inferred_shared" => Ok(IncanInputAccess::InferredShared),
            "shared" => Ok(IncanInputAccess::Shared),
            "exclusive" => Ok(IncanInputAccess::Exclusive),
            "owned" => Ok(IncanInputAccess::Owned),
            _ => Err(NodeBindingError::MissingNode),
        }
    }
    /// A flow node: its event, its successors and its span.
    fn node(&mut self) -> Result<Node, NodeBindingError> {
        Ok(Node {
            event: self.event()?,
            successors: self.list(Self::number)?,
            span: self.semantic_span()?,
        })
    }
    /// Nothing, the borrow that starts a loan, or an access to a place, possibly through a loan.
    fn event(&mut self) -> Result<Event, NodeBindingError> {
        match self.token()? {
            "nothing" => Ok(Event::Nothing),
            "borrow" => Ok(Event::Borrow(LoanId(self.number()?))),
            "access" => Ok(Event::Access {
                place: self.place()?,
                access: self.access()?,
                through: self.loan_option()?,
            }),
            _ => Err(NodeBindingError::MissingNode),
        }
    }

    /// Require complete consumption, preventing hidden trailing facts from being ignored.
    pub fn finish(&mut self) -> Result<(), NodeBindingError> {
        if self.values.next().is_some() {
            return Err(NodeBindingError::MissingNode);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{canonical_key, ordered_fields, ordered_key};

    /// Map keys count UTF-8 bytes and frame embedded separators; readers require the producer's exact ordering.
    #[test]
    fn unicode_map_keys_use_unambiguous_byte_frames() -> Result<(), Box<dyn std::error::Error>> {
        let wide = vec!["é".into(), "a:b".into()];
        let narrow = vec!["z".into(), "a:b".into()];
        assert_eq!(canonical_key(&wide), "2:é3:a:b");
        assert_eq!(canonical_key(&narrow), "1:z3:a:b");
        assert_ne!(
            canonical_key(&["a".into(), "b".into()]),
            canonical_key(&["a1:b".into()])
        );
        let mut fields = Vec::new();
        ordered_fields(
            vec![
                (canonical_key(&wide), wide.clone()),
                (canonical_key(&narrow), narrow.clone()),
            ],
            &mut fields,
        )?;
        assert_eq!(fields, vec!["2", "z", "a:b", "é", "a:b"]);
        let mut previous = String::new();
        ordered_key(&mut previous, &narrow, 0)?;
        ordered_key(&mut previous, &wide, 0)?;
        assert!(ordered_key(&mut previous, &wide, 0).is_err());
        assert!(ordered_key(&mut previous, &narrow, 0).is_err());
        Ok(())
    }
}
