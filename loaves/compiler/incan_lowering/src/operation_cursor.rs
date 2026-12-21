//! Resolve a native operation before emission using the checked frame's lexical tree.

use std::sync::Arc;

use incan_mir_plan_native::operation_recipe::{FrameOperationTable, OperationRecipe};
use internal_models_native::namespace_operation_sites::{LexicalComponent, OperationInput, SiteOrdinal};

/// Lexical position of the current emission, distinct from a reached but unissued subtree.
#[derive(Clone, Copy)]
pub(crate) enum OperationPosition {
    Root,
    Site(SiteOrdinal),
    Unissued,
}

/// Cursor for an issued frame. An empty table needs no executable index or retained payload. A copy shares the index
/// and keeps the position it was taken at.
#[derive(Clone)]
pub(crate) struct OperationCursor {
    directory: Option<Arc<Directory>>,
    current: OperationPosition,
}

/// Sparse sorted child and operation intervals into the frame's immutable recipe table.
struct Directory {
    table: Arc<FrameOperationTable>,
    children: Vec<usize>,
    operations: Vec<usize>,
    scopes: Vec<ScopeOffsets>,
}

/// The first child and operation of a checked site. The following site's offsets also end its ranges.
#[derive(Clone, Copy, Default)]
struct ScopeOffsets {
    children: usize,
    operations: usize,
}

/// Borrow a selected recipe across mutable MIR emission without copying any of its owned payloads.
pub(crate) struct OperationClaim {
    table: Arc<FrameOperationTable>,
    position: usize,
}

impl OperationCursor {
    /// Index the admitted table once, preserving its original declaration order.
    pub(crate) fn new(table: FrameOperationTable) -> Result<Self, String> {
        let directory = if table.operations.is_empty() {
            None
        } else {
            Some(Arc::new(Directory::index(Arc::new(table))?))
        };
        Ok(Self {
            directory,
            current: OperationPosition::Root,
        })
    }

    /// Issue a synthetic owner's header calls at its entry site, the same way a checked frame's declaration issues its
    /// roster, so the owner's body claims each call it makes from the header that declared it.
    pub(crate) fn from_header<'a>(
        externals: impl IntoIterator<Item = &'a incan_mir_plan_native::ExternalFunction>,
    ) -> Result<Self, String> {
        let mut operations = crate::operation_recipes::OperationClosure::default();
        operations.declared_natives(externals);
        Self::new(operations.finish(0))
    }

    /// Claim a header call of a synthetic owner whose body has no frame builder: the owner issues its header and
    /// claims each call from it, as a builder frame does.
    pub(crate) fn claim_header(
        &self,
        declaration: &incan_mir_plan_native::ExternalFunction,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<ClaimedCall, String> {
        self.claim_declared(declaration, span)?
            .ok_or_else(|| format!("native call `{}` is not in its owner's header", declaration.path))
    }

    /// Borrow the declaration-owned table while building this evaluator's execution index.
    pub(crate) fn for_evaluator(table: &Arc<FrameOperationTable>) -> Result<Self, String> {
        let directory = if table.operations.is_empty() {
            None
        } else {
            Some(Arc::new(Directory::index(Arc::clone(table))?))
        };
        Ok(Self {
            directory,
            current: OperationPosition::Root,
        })
    }

    /// Enter one original checked component, preserving the enclosing site for the caller to restore.
    pub(crate) fn enter(&mut self, component: LexicalComponent) -> OperationPosition {
        let previous = self.current;
        self.current = self
            .directory
            .as_ref()
            .and_then(|directory| directory.child(previous, component))
            .map_or(OperationPosition::Unissued, OperationPosition::Site);
        previous
    }

    /// Restore the enclosing position after an emitted operation, including on refusal.
    pub(crate) fn leave(&mut self, previous: OperationPosition) {
        self.current = previous;
    }

    /// Lend the one recipe selected by this checked input at the active lexical position.
    pub(crate) fn claim(&self, input: OperationInput) -> Option<OperationClaim> {
        self.directory.as_ref()?.claim(self.current, input)
    }

    /// Lend the declared native call to `path` that the active checked position or an enclosing one closed, or else
    /// the one the frame's declaration issued at its entry site for an operand-independent runtime call. With an
    /// `expected` ABI, only the issued call with exactly that ABI answers.
    pub(crate) fn claim_target(
        &self,
        path: &str,
        expected: Option<&incan_mir_plan_native::ExternalFunction>,
    ) -> Result<Option<OperationClaim>, String> {
        let Some(directory) = &self.directory else {
            return Ok(None);
        };
        let mut position = self.current;
        while let OperationPosition::Site(site) = position {
            if let Some(claim) = directory.claim_target(site, path, expected)? {
                return Ok(Some(claim));
            }
            position = directory
                .table
                .sites
                .get(site.0)
                .and_then(|site| site.parent)
                .map_or(OperationPosition::Root, OperationPosition::Site);
        }
        match directory.entry_site() {
            Some(entry) => directory.claim_target(entry, path, expected),
            None => Ok(None),
        }
    }

    /// Claim the issued call whose ABI is exactly `declaration`, from the current site outward to the entry.
    pub(crate) fn claim_declared(
        &self,
        declaration: &incan_mir_plan_native::ExternalFunction,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<Option<ClaimedCall>, String> {
        self.claim_target(&declaration.path, Some(declaration))?
            .map(|claim| claim.call(span))
            .transpose()
    }

    /// Describe every call to `path` this frame's table issued, wherever it was issued, for a refused claim.
    pub(crate) fn issued(&self, path: &str) -> String {
        use incan_mir_plan_native::CalleeKind;
        use incan_mir_plan_native::operation_recipe::{CallOperation, OperationEffect, OperationRoute};
        let Some(directory) = &self.directory else {
            return "no issued operations".into();
        };
        let issued = directory
            .table
            .operations
            .iter()
            .filter(|recipe| {
                let OperationRoute::Call(CallOperation::Declared(effect)) = recipe.route else {
                    return false;
                };
                matches!(
                    directory.table.effects.get(effect),
                    Some(OperationEffect::Target { callee, .. })
                        if matches!(&callee.kind, CalleeKind::External(target) | CalleeKind::Instantiated(target, _)
                            if target == path)
                )
            })
            .map(|recipe| {
                let parameters = recipe
                    .operands
                    .iter()
                    .map(|operand| operand.ty.as_ref())
                    .collect::<Vec<_>>();
                format!("{parameters:?} at {:?}", recipe.address)
            })
            .collect::<Vec<_>>();
        if issued.is_empty() {
            "none issued".into()
        } else {
            format!("issued {}", issued.join("; "))
        }
    }
}

impl Directory {
    /// Index the admitted table once, preserving its original declaration order.
    fn index(table: Arc<FrameOperationTable>) -> Result<Self, String> {
        let scope_count = table.sites.len() + 1;
        let mut scopes = vec![ScopeOffsets::default(); scope_count + 1];
        for site in table.sites.iter() {
            let scope = site.parent.map_or(0, scope_index);
            if scope >= scope_count {
                return Err("native recipe has a child outside its lexical directory".into());
            }
            scopes[scope].children += 1;
        }
        for operation in &table.operations {
            let scope = scope_index(operation.address.site);
            if scope >= scope_count {
                return Err(format!(
                    "native recipe operation {:?} has no scope in its {} lexical sites",
                    operation.address,
                    table.sites.len()
                ));
            }
            scopes[scope].operations += 1;
        }
        let mut end = ScopeOffsets::default();
        for scope in &mut scopes {
            end.children += scope.children;
            end.operations += scope.operations;
            *scope = end;
        }

        // Fill each interval backward so the same offsets become its start positions.
        let mut children = vec![0; table.sites.len()];
        for (position, site) in table.sites.iter().enumerate().rev() {
            let scope = &mut scopes[site.parent.map_or(0, scope_index)];
            scope.children -= 1;
            children[scope.children] = position;
        }
        let mut operations = vec![0; table.operations.len()];
        for (position, operation) in table.operations.iter().enumerate().rev() {
            let scope = &mut scopes[scope_index(operation.address.site)];
            scope.operations -= 1;
            operations[scope.operations] = position;
        }
        for [start, end] in scopes.array_windows() {
            children[start.children..end.children].sort_unstable_by_key(|&position| table.sites[position].component);
            operations[start.operations..end.operations]
                .sort_unstable_by_key(|&position| table.operations[position].address.input);
        }

        Ok(Self {
            table,
            children,
            operations,
            scopes,
        })
    }

    /// Resolve a checked child by its parent-local original position.
    fn child(&self, parent: OperationPosition, component: LexicalComponent) -> Option<SiteOrdinal> {
        let (start, end) = self.range(parent)?;
        let children = &self.children[start.children..end.children];
        let found = children
            .binary_search_by_key(&component, |&position| self.table.sites[position].component)
            .ok()?;
        Some(SiteOrdinal(children[found]))
    }

    /// Lend one recipe at its admitted address without copying the operation or effect tables.
    fn claim(&self, parent: OperationPosition, input: OperationInput) -> Option<OperationClaim> {
        let (start, end) = self.range(parent)?;
        let operations = &self.operations[start.operations..end.operations];
        let found = operations
            .binary_search_by_key(&input, |&position| self.table.operations[position].address.input)
            .ok()?;
        Some(OperationClaim {
            table: Arc::clone(&self.table),
            position: operations[found],
        })
    }

    /// Find the declared call whose native target is `path` among the operations issued at one site. With an
    /// `expected` ABI the call must have exactly that ABI; without one, every match there must carry the same ABI, or
    /// the target is not operand-independent and needs its own checked address.
    fn claim_target(
        &self,
        site: SiteOrdinal,
        path: &str,
        expected: Option<&incan_mir_plan_native::ExternalFunction>,
    ) -> Result<Option<OperationClaim>, String> {
        use incan_mir_plan_native::CalleeKind;
        use incan_mir_plan_native::operation_recipe::{
            CallOperation, OperationEffect, OperationResult, OperationRoute,
        };
        let Some((start, end)) = self.range(OperationPosition::Site(site)) else {
            return Ok(None);
        };
        let target = |position: usize| {
            let recipe = &self.table.operations[position];
            let OperationRoute::Call(CallOperation::Declared(effect)) = recipe.route else {
                return None;
            };
            match self.table.effects.get(effect) {
                Some(OperationEffect::Target { callee, .. })
                    if matches!(&callee.kind, CalleeKind::External(target) | CalleeKind::Instantiated(target, _)
                        if target == path) =>
                {
                    Some((&callee.kind, recipe))
                }
                _ => None,
            }
        };
        let declares = |kind: &CalleeKind, recipe: &OperationRecipe, abi: &incan_mir_plan_native::ExternalFunction| {
            let type_arguments: &[incan_mir_plan_native::PlanType] = match kind {
                CalleeKind::Instantiated(_, types) => types,
                _ => &[],
            };
            type_arguments == abi.type_arguments.as_slice()
                && matches!(&recipe.result, OperationResult::Temporary(result) if *result == abi.return_type)
                && recipe.operands.len() == abi.parameters.len()
                && recipe
                    .operands
                    .iter()
                    .zip(&abi.parameters)
                    .all(|(operand, parameter)| operand.ty.as_ref() == Some(parameter))
        };
        let mut matches = self.operations[start.operations..end.operations]
            .iter()
            .filter_map(|&position| target(position).map(|selected| (position, selected)));
        let selected = match expected {
            Some(abi) => matches.find(|(_, (kind, recipe))| declares(kind, recipe, abi)),
            None => {
                let first = matches.next();
                if let Some((_, (kind, recipe))) = first {
                    let same = |other: &OperationRecipe| {
                        other.result == recipe.result
                            && other.operands.len() == recipe.operands.len()
                            && other
                                .operands
                                .iter()
                                .zip(&recipe.operands)
                                .all(|(left, right)| left.ty == right.ty)
                    };
                    if matches.any(|(_, (other_kind, other))| other_kind != kind || !same(other)) {
                        return Err(format!(
                            "native call `{path}` has more than one declared signature at one site"
                        ));
                    }
                }
                first
            }
        };
        Ok(selected.map(|(position, _)| OperationClaim {
            table: Arc::clone(&self.table),
            position,
        }))
    }

    /// The frame-wide site where declaration preparation issues its operand-independent native calls.
    fn entry_site(&self) -> Option<SiteOrdinal> {
        self.table
            .sites
            .iter()
            .position(|site| site.parent.is_none() && site.component == LexicalComponent::Entry)
            .map(SiteOrdinal)
    }

    /// Locate the indexed intervals for the exact reached prefix.
    fn range(&self, position: OperationPosition) -> Option<(ScopeOffsets, ScopeOffsets)> {
        let position = match position {
            OperationPosition::Root => 0,
            OperationPosition::Site(site) => scope_index(site),
            OperationPosition::Unissued => return None,
        };
        Some((
            *self.scopes.get(position)?,
            *self.scopes.get(position.saturating_add(1))?,
        ))
    }
}

impl OperationClaim {
    /// Require the declared evaluator effect to belong to the original child position of this operation.
    pub(crate) fn verify_evaluator(&self, effect: usize, component: LexicalComponent) -> Result<(), String> {
        use incan_mir_plan_native::operation_recipe::OperationEffect;
        let Some(OperationEffect::Helper {
            evaluator: Some(site), ..
        }) = self.table.effects.get(effect)
        else {
            return Err("native operation has no declared evaluator position".into());
        };
        if self
            .table
            .sites
            .get(site.0)
            .is_some_and(|site| site.parent == Some(self.recipe().address.site) && site.component == component)
        {
            Ok(())
        } else {
            Err(format!(
                "native operation has an evaluator at the wrong checked position for {component:?}"
            ))
        }
    }
    /// Lend the selected closed instructions for the duration of this operation's emission.
    pub(crate) fn recipe(&self) -> &OperationRecipe {
        &self.table.operations[self.position]
    }

    /// Lend the exact effect occurrences used by those instructions.
    pub(crate) fn effects(&self) -> &[incan_mir_plan_native::operation_recipe::OperationEffect] {
        &self.table.effects
    }
}

/// Keep the implicit root at zero, before any addressable checked site.
fn scope_index(site: SiteOrdinal) -> usize {
    site.0.saturating_add(1)
}

/// A native call issued by declaration preparation. Lowering supplies only its operands and destination: the target
/// and its ABI come from the recipe a checked operation claimed or from the header a synthetic owner was declared
/// with, so the frame's roster entry and the emitted call are one value.
pub(crate) struct ClaimedCall {
    declaration: incan_mir_plan_native::ExternalFunction,
}

impl OperationClaim {
    /// Take the declared native call this recipe names, with the ABI rebuilt from its target, operands and result.
    pub(crate) fn call(&self, span: &incan_mir_plan_native::SourceSpan) -> Result<ClaimedCall, String> {
        crate::calls::declared_call::claimed_external(self, span).map(|declaration| ClaimedCall { declaration })
    }
}

impl ClaimedCall {
    /// The declared parameters, for a caller that prepares each operand in its declared carrier.
    pub(crate) fn parameters(&self) -> &[incan_mir_plan_native::PlanType] {
        &self.declaration.parameters
    }

    /// The native result this call returns, for a caller that prepares its destination first.
    pub(crate) fn result(&self) -> &incan_mir_plan_native::PlanType {
        &self.declaration.return_type
    }

    /// Terminate the block with this call into a fresh `destination` and record returned text in the drop ledger.
    pub(crate) fn emit(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        let owned = self.declaration.return_type == incan_mir_plan_native::PlanType::String;
        let local = destination.local;
        self.terminate(builder, arguments, destination, span)?;
        if owned {
            builder.owned.push(local);
        }
        Ok(())
    }

    /// Terminate the block with this call into a fresh `destination` and record any returned owner (a model, enum,
    /// text, owned collection or tuple holding one) in the drop ledger until the caller consumes it.
    pub(crate) fn emit_owning(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        use incan_mir_plan_native::PlanType;
        let result = &self.declaration.return_type;
        let owned = matches!(result, PlanType::Model(..) | PlanType::Enum(..) | PlanType::String)
            || crate::collections::is_owned_collection(result)
            || crate::tuples::tuple_has_owners(result);
        let local = destination.local;
        self.terminate(builder, arguments, destination, span)?;
        if owned {
            builder.owned.push(local);
        }
        Ok(())
    }

    /// Terminate the block with this call into `destination` without a drop ledger entry: the caller, or the cursor
    /// the result feeds, owns what it returns.
    pub(crate) fn emit_unowned(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        self.terminate(builder, arguments, destination, span)
    }

    /// Retain this call's declaration in the frame's roster and lend its callee to a body the caller assembles
    /// itself: a synthesized helper or a raw block whose terminator the caller builds.
    pub(crate) fn callee(self, builder: &mut crate::frame::Builder) -> incan_mir_plan_native::CalleeKind {
        let callee = crate::frame::declared_callee(&self.declaration);
        builder.externals.push(self.declaration);
        callee
    }

    /// Deliver this call's result into `destination` as a checked call result: an owned result is materialized in its
    /// declared carrier, converted at the value boundary and replaces the destination's previous owner.
    pub(crate) fn emit_result(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        let result = self.declaration.return_type.clone();
        crate::callable_calls::deliver_callable_result(builder, destination, result, span, |builder, place| {
            self.terminate(builder, arguments, place, span)
        })
    }

    /// The call terminator for a synthetic owner whose body is assembled block by block, without a frame builder.
    /// The owner's header already holds the declaration, so only the terminator is returned.
    pub(crate) fn terminator(
        self,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        target: i64,
        unwind: incan_mir_plan_native::Unwind,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<incan_mir_plan_native::TerminatorKind, String> {
        self.admit(&arguments)?;
        let callee = incan_mir_plan_native::Callee {
            kind: crate::frame::declared_callee(&self.declaration),
            span: span.clone(),
        };
        Ok(incan_mir_plan_native::TerminatorKind::Call(
            callee,
            arguments,
            destination,
            target,
            unwind,
        ))
    }

    /// Terminate the block with this call and retain its declaration in the frame's roster: the one place lowering
    /// emits a native call.
    fn terminate(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        self.admit(&arguments)?;
        let callee = crate::frame::declared_callee(&self.declaration);
        builder.externals.push(self.declaration);
        crate::frame::terminate_call(builder, callee, arguments, destination, span);
        Ok(())
    }

    /// The operand count must match the declared parameters.
    fn admit(&self, arguments: &[incan_mir_plan_native::Operand]) -> Result<(), String> {
        if arguments.len() != self.declaration.parameters.len() {
            return Err(format!(
                "native call `{}` declares {} operands but was given {}",
                self.declaration.path,
                self.declaration.parameters.len(),
                arguments.len()
            ));
        }
        Ok(())
    }
}

impl crate::frame::Builder {
    /// The issued calls this frame claims from: its own operation cursor, or else the claims an enclosing frame lent
    /// it or its synthetic header issued.
    fn native_claims(&self, path: &str) -> Result<&OperationCursor, String> {
        self.operation_cursor
            .as_ref()
            .or(self.native_claims.as_ref())
            .ok_or_else(|| format!("{} emits native call `{path}` but issued no calls", self.name))
    }

    /// Lend this frame's issued calls, at its current position, to a helper frame it lowers and whose calls its
    /// declaration issued.
    pub(crate) fn lend_claims(&self) -> Option<OperationCursor> {
        self.operation_cursor.clone().or_else(|| self.native_claims.clone())
    }

    /// Claim the fixed native call to `path` that declaration preparation issued at the active position or the frame
    /// entry.
    pub(crate) fn claim_native(
        &self,
        path: &str,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<ClaimedCall, String> {
        let cursor = self.native_claims(path)?;
        cursor
            .claim_target(path, None)?
            .ok_or_else(|| self.missing_recipe(format_args!("native call `{path}` ({})", cursor.issued(path))))?
            .call(span)
    }

    /// Claim the issued native call whose ABI is exactly the one this lowering selected, so the emitted call and
    /// its roster entry are the ones declaration preparation issued.
    pub(crate) fn claim_declared(
        &self,
        declaration: incan_mir_plan_native::ExternalFunction,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<ClaimedCall, String> {
        let cursor = self.native_claims(&declaration.path)?;
        cursor.claim_declared(&declaration, span)?.ok_or_else(|| {
            self.missing_recipe(format_args!(
                "native call `{}` with parameters {:?} returning {:?} ({})",
                declaration.path,
                declaration.parameters,
                declaration.return_type,
                cursor.issued(&declaration.path)
            ))
        })
    }
}
