//! Encode the checked operation directory with the selected frame's other nominal facts.

use internal_models_native::namespace_operation_sites::{
    CheckedOperation, CheckedOperationSites, LexicalComponent, LexicalSite, OperationAddress, OperationFact,
    OperationFactKind, OperationInput, SiteOrdinal,
};

use super::{Cell, Project, field, read_fields};

const SITES: u64 = field(b"sites_");
const OPERATIONS: u64 = field(b"ops___");
const INDEX: u64 = field(b"index_");

/// Carry the compact fields in their own record or directly in the enclosing frame demand, as selected by its profile.
pub(super) fn project_compact(directory: Option<&CheckedOperationSites>, inline: bool) -> Cell {
    directory.map_or(Cell::None, |directory| {
        let sites = directory.sites.iter().map(|site| {
            let (selector, index) = site.component.wire_case();
            Cell::Tuple(vec![
                site.parent.map(|parent| parent.0).project(),
                compact_case(selector, index),
            ])
        });
        let operations = directory.operations.iter().map(|operation| {
            let (selector, index) = operation.address.input.wire_case();
            let facts = operation.facts.iter().map(|fact| {
                let (kind, _) = fact.kind.wire_case();
                (field(kind), fact.position).project()
            });
            Cell::Tuple(vec![
                operation.address.site.0.project(),
                compact_case(selector, index),
                Cell::List(facts.collect()),
            ])
        });
        let sites = Cell::List(sites.collect());
        let operations = Cell::List(operations.collect());
        let value = if inline {
            Cell::Tuple(vec![sites, operations])
        } else {
            Cell::Record(vec![(SITES, sites), (OPERATIONS, operations)])
        };
        Cell::Some(Box::new(value))
    })
}

/// Restore the same checked alternatives as the predecessor, with registry validation before binding any fact.
pub(super) fn restore_compact(directory: Cell, inline: bool) -> Result<Option<CheckedOperationSites>, String> {
    let value = match directory {
        Cell::None => return Ok(None),
        Cell::Some(value) => *value,
        _ => return Err("invalid compact checked operation directory option".into()),
    };
    let [sites, operations] = if inline {
        let Cell::Tuple(fields) = value else {
            return Err("invalid enclosing checked operation directory".into());
        };
        fields
            .try_into()
            .map_err(|_| "invalid enclosing checked operation fields")?
    } else {
        directory_fields(value)?
    };
    let Cell::List(sites) = sites else {
        return Err("invalid compact checked lexical sites".into());
    };
    let Cell::List(operations) = operations else {
        return Err("invalid compact checked operation rows".into());
    };
    let sites = sites
        .into_iter()
        .map(|site| {
            let (parent, (selector, index)) = <(Option<usize>, (u64, Option<usize>))>::restore(site)?;
            Ok(LexicalSite {
                parent: parent.map(SiteOrdinal),
                component: LexicalComponent::from_wire_case(&selector_bytes(selector)?, index).map_err(String::from)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let operations = operations
        .into_iter()
        .map(restore_compact_operation)
        .collect::<Result<_, _>>()?;
    Ok(Some(CheckedOperationSites {
        sites: sites.into(),
        operations,
    }))
}

/// Read the compact position and each existing checked fact by its registered selector.
fn restore_compact_operation(value: Cell) -> Result<CheckedOperation, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid compact checked operation row".into());
    };
    let [site, input, facts] = fields
        .try_into()
        .map_err(|_| "invalid compact checked operation row fields")?;
    let (selector, index) = <(u64, Option<usize>)>::restore(input)?;
    let Cell::List(facts) = facts else {
        return Err("invalid compact checked operation facts".into());
    };
    let facts = facts
        .into_iter()
        .map(|fact| {
            let (selector, position) = <(u64, usize)>::restore(fact)?;
            Ok(OperationFact {
                kind: OperationFactKind::from_wire_case(&selector_bytes(selector)?, None).map_err(String::from)?,
                position,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok(CheckedOperation {
        address: OperationAddress {
            site: SiteOrdinal(usize::restore(site)?),
            input: OperationInput::from_wire_case(&selector_bytes(selector)?, index).map_err(String::from)?,
        },
        facts,
    })
}

/// Encode a position using the canonical field identity and its original optional index.
fn compact_case(selector: &[u8; 6], index: Option<usize>) -> Cell {
    (field(selector), index).project()
}

/// Extract the two fields shared by both checked directory profiles.
fn directory_fields(value: Cell) -> Result<[Cell; 2], String> {
    let Cell::Record(fields) = value else {
        return Err("invalid checked operation directory".into());
    };
    read_fields(fields, [SITES, OPERATIONS])
}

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
        let [sites, operations] = directory_fields(value)?;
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
    Ok((selector_bytes(selector)?, index))
}

/// Preserve the registry's six-byte selector identity and refuse extra bits.
fn selector_bytes(selector: u64) -> Result<[u8; 6], String> {
    let [0, 0, a, b, c, d, e, f] = selector.to_be_bytes() else {
        return Err("invalid checked operation selector".into());
    };
    Ok([a, b, c, d, e, f])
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
