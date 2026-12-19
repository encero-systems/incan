//! Encode the checked operation directory with the selected frame's other nominal facts.

use internal_models_native::namespace_operation_sites::{
    CheckedOperation, CheckedOperationSites, LexicalComponent, LexicalSite, OperationAddress, OperationFact,
    OperationFactKind, OperationInput, SiteOrdinal,
};

use super::{Cell, Project, field, read_fields};

const SITES: u64 = field(b"sites_");
const OPERATIONS: u64 = field(b"ops___");
const INDEX: u64 = field(b"index_");

impl Project for CheckedOperationSites {
    /// Keep a prefix once per frame and reference existing demand payloads from each operation.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (SITES, LexicalSite::project_list(&self.sites)),
            (OPERATIONS, self.operations.project()),
        ])
    }

    /// Restore the directory under its typed profile. The frame reader validates the referenced facts afterward.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("invalid checked operation directory".into());
        };
        let [sites, operations] = read_fields(fields, [SITES, OPERATIONS])?;
        Ok(Self {
            sites: LexicalSite::restore_list(sites)?.into(),
            operations: CheckedOperation::restore_list(operations)?,
        })
    }
}

impl Project for LexicalSite {
    /// Refer to the previous lexical prefix by its original frame-local ordinal.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![
            self.parent.map(|parent| parent.0).project(),
            self.component.project(),
        ])
    }

    /// Parse the lexical edge without resolving its parent until the complete directory is admitted.
    fn restore(value: Cell) -> Result<Self, String> {
        let (parent, component) = <(Option<usize>, LexicalComponent)>::restore(value)?;
        Ok(Self {
            parent: parent.map(SiteOrdinal),
            component,
        })
    }
}

impl Project for CheckedOperation {
    /// Persist the site's typed input and declaration-order fact references.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![
            self.address.site.0.project(),
            self.address.input.project(),
            self.facts.project(),
        ])
    }

    /// Restore one operation with its checked references still unbound.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Tuple(fields) = value else {
            return Err("invalid checked operation row".into());
        };
        let [site, input, facts] = fields.try_into().map_err(|_| "invalid checked operation row fields")?;
        Ok(Self {
            address: OperationAddress {
                site: SiteOrdinal(usize::restore(site)?),
                input: OperationInput::restore(input)?,
            },
            facts: OperationFact::restore_list(facts)?,
        })
    }
}

impl Project for OperationFact {
    /// Pair an existing fact list selector with its original index.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![self.kind.project(), self.position.project()])
    }

    /// Restore the reference before binding it against the enclosing frame's facts.
    fn restore(value: Cell) -> Result<Self, String> {
        let (kind, position) = <(OperationFactKind, usize)>::restore(value)?;
        Ok(Self { kind, position })
    }
}

/// Project the only two payload shapes shared by checked lexical position alternatives.
fn project_case(selector: &[u8; 6], index: Option<usize>) -> Cell {
    let fields = index.map_or_else(Vec::new, |index| vec![(INDEX, index.project())]);
    Cell::Variant(field(selector), fields)
}

/// Read a selector and its optional index, leaving the variant table to check the required payload.
fn restore_case(value: Cell) -> Result<([u8; 6], Option<usize>), String> {
    let Cell::Variant(selector, fields) = value else {
        return Err("invalid checked operation alternative".into());
    };
    let index = if fields.is_empty() {
        None
    } else {
        let [index] = read_fields(fields, [INDEX])?;
        Some(usize::restore(index)?)
    };
    let selector = selector.to_be_bytes();
    let [0, 0, a, b, c, d, e, f] = selector else {
        return Err("invalid checked operation selector".into());
    };
    Ok(([a, b, c, d, e, f], index))
}

macro_rules! project_positions {
    ($($kind:ty),+ $(,)?) => {
        $(impl Project for $kind {
            /// Write the case and index using the shared position vocabulary.
            fn project(&self) -> Cell {
                let (selector, index) = self.wire_case();
                project_case(selector, index)
            }

            /// Admit only selectors and index shapes belonging to this position type.
            fn restore(value: Cell) -> Result<Self, String> {
                let (selector, index) = restore_case(value)?;
                Self::from_wire_case(&selector, index).map_err(String::from)
            }
        })+
    };
}

project_positions!(LexicalComponent, OperationInput, OperationFactKind);
