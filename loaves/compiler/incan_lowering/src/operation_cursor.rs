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
