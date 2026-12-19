//! Resolve a native operation before emission using the checked frame's lexical tree.

use std::ops::Range;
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
    intervals: Vec<Intervals>,
}

/// Local lookup ranges under one shared lexical prefix.
#[derive(Default)]
struct Intervals {
    children: Range<usize>,
    operations: Range<usize>,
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
            Some(Directory::index(table)?)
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
    fn index(table: FrameOperationTable) -> Result<Self, String> {
        let mut children = (0..table.sites.len()).collect::<Vec<_>>();
        children.sort_unstable_by_key(|&position| table.sites[position]);
        let mut operations = (0..table.operations.len()).collect::<Vec<_>>();
        operations.sort_unstable_by_key(|&position| table.operations[position].address);

        let mut intervals = (0..=table.sites.len())
            .map(|_| Intervals::default())
            .collect::<Vec<_>>();
        for (start, group) in groups(&children, |position| table.sites[position].parent) {
            let parent = table.sites[group[0]].parent.map_or(0, |parent| parent.0 + 1);
            let interval = intervals
                .get_mut(parent)
                .ok_or("native recipe has a child outside its lexical directory")?;
            interval.children = start..start + group.len();
        }
        for (start, group) in groups(&operations, |position| table.operations[position].address.site) {
            let parent = table.operations[group[0]].address.site.0 + 1;
            let interval = intervals.get_mut(parent).ok_or_else(|| {
                format!(
                    "native recipe operation {:?} has no scope in its {} lexical sites",
                    table.operations[group[0]].address,
                    table.sites.len()
                )
            })?;
            interval.operations = start..start + group.len();
        }
        Ok(Self {
            table: Arc::new(table),
            children,
            operations,
            intervals,
        })
    }

    /// Resolve a checked child by its parent-local original position.
    fn child(&self, parent: OperationPosition, component: LexicalComponent) -> Option<SiteOrdinal> {
        let interval = self.interval(parent)?;
        let children = &self.children[interval.children.clone()];
        let found = children
            .binary_search_by_key(&component, |&position| self.table.sites[position].component)
            .ok()?;
        Some(SiteOrdinal(children[found]))
    }

    /// Lend one recipe at its admitted address without copying the operation or effect tables.
    fn claim(&self, parent: OperationPosition, input: OperationInput) -> Option<OperationClaim> {
        let interval = self.interval(parent)?;
        let operations = &self.operations[interval.operations.clone()];
        let found = operations
            .binary_search_by_key(&input, |&position| self.table.operations[position].address.input)
            .ok()?;
        Some(OperationClaim {
            table: Arc::clone(&self.table),
            position: operations[found],
        })
    }

    /// Locate the indexed intervals for the exact reached prefix.
    fn interval(&self, position: OperationPosition) -> Option<&Intervals> {
        match position {
            OperationPosition::Root => self.intervals.first(),
            OperationPosition::Site(site) => self.intervals.get(site.0 + 1),
            OperationPosition::Unissued => None,
        }
    }
}

impl OperationClaim {
    /// Lend the selected closed instructions for the duration of this operation's emission.
    pub(crate) fn recipe(&self) -> &OperationRecipe {
        &self.table.operations[self.position]
    }

    /// Lend the exact effect occurrences used by those instructions.
    pub(crate) fn effects(&self) -> &[incan_mir_plan_native::operation_recipe::OperationEffect] {
        &self.table.effects
    }
}

/// Scan each sorted index once, keeping the offset of every local interval.
fn groups<K: Eq>(order: &[usize], key: impl Fn(usize) -> K) -> impl Iterator<Item = (usize, &[usize])> {
    order
        .chunk_by(move |&left, &right| key(left) == key(right))
        .scan(0, |start, group| {
            let position = *start;
            *start += group.len();
            Some((position, group))
        })
}
