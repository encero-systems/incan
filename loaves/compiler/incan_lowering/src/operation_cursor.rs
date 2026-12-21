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

/// Cursor for an issued frame. An empty table needs no executable index or retained payload.
pub(crate) struct OperationCursor {
    directory: Option<Directory>,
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
            Some(Directory::index(Arc::new(table))?)
        };
        Ok(Self {
            directory,
            current: OperationPosition::Root,
        })
    }

    /// Borrow the declaration-owned table while building this evaluator's execution index.
    pub(crate) fn for_evaluator(table: &Arc<FrameOperationTable>) -> Result<Self, String> {
        let directory = if table.operations.is_empty() {
            None
        } else {
            Some(Directory::index(Arc::clone(table))?)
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
                let parameters = recipe.operands.iter().map(|operand| operand.ty.as_ref()).collect::<Vec<_>>();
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
        use incan_mir_plan_native::operation_recipe::{CallOperation, OperationEffect, OperationResult, OperationRoute};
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
                        return Err(format!("native call `{path}` has more than one declared signature at one site"));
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
    /// The call a synthetic owner's header holds: its declaration selected it once, and the owner's body emits it.
    pub(crate) fn header(declaration: incan_mir_plan_native::ExternalFunction) -> Self {
        Self { declaration }
    }

    /// Terminate the block with this call, retain its declaration in the frame's roster and record returned text in
    /// the drop ledger. The operand count must match the declared parameters.
    pub(crate) fn emit(
        self,
        builder: &mut crate::frame::Builder,
        arguments: Vec<incan_mir_plan_native::Operand>,
        destination: incan_mir_plan_native::Place,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<(), String> {
        if arguments.len() != self.declaration.parameters.len() {
            return Err(format!(
                "native call `{}` declares {} operands but was given {}",
                self.declaration.path,
                self.declaration.parameters.len(),
                arguments.len()
            ));
        }
        let owned = self.declaration.return_type == incan_mir_plan_native::PlanType::String;
        let callee = crate::frame::declared_callee(&self.declaration);
        let local = destination.local;
        builder.externals.push(self.declaration);
        crate::frame::terminate_call(builder, callee, arguments, destination, span);
        if owned {
            builder.owned.push(local);
        }
        Ok(())
    }
}

impl crate::frame::Builder {
    /// Claim the fixed native call to `path` that declaration preparation issued at the active position or the frame
    /// entry. A frame lowered with no issued operation table (lowering's unit builders and helper frames declared
    /// outside any checked statement) selects through `unissued`, the same declaration function its declaration uses.
    pub(crate) fn claim_native(
        &self,
        path: &str,
        unissued: impl FnOnce() -> incan_mir_plan_native::ExternalFunction,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<ClaimedCall, String> {
        let Some(cursor) = &self.operation_cursor else {
            return Ok(ClaimedCall { declaration: unissued() });
        };
        cursor
            .claim_target(path, None)?
            .ok_or_else(|| self.missing_recipe(format_args!("native call `{path}` ({})", cursor.issued(path))))?
            .call(span)
    }

    /// Claim the issued native call whose ABI is exactly the one this lowering selected, so the emitted call and
    /// its roster entry are the ones declaration preparation issued. A frame lowered with no issued operation table
    /// emits the selection as declared.
    pub(crate) fn claim_declared(
        &self,
        declaration: incan_mir_plan_native::ExternalFunction,
        span: &incan_mir_plan_native::SourceSpan,
    ) -> Result<ClaimedCall, String> {
        let Some(cursor) = &self.operation_cursor else {
            return Ok(ClaimedCall { declaration });
        };
        cursor
            .claim_target(&declaration.path, Some(&declaration))?
            .ok_or_else(|| {
                self.missing_recipe(format_args!(
                    "native call `{}` with parameters {:?} returning {:?} ({})",
                    declaration.path,
                    declaration.parameters,
                    declaration.return_type,
                    cursor.issued(&declaration.path)
                ))
            })?
            .call(span)
    }
}
