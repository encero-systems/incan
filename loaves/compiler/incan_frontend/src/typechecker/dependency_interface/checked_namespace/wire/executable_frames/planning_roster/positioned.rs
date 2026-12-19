//! Request-owned declaration ranges shared by receiver checking and native planning.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_semantics_core::body_ir::{Body, BodyIrModule, LoafCallable, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};
use internal_models::MappedView;
use internal_models_native::namespace_layout_records::DeclarationIndex;
use internal_models_native::namespace_rows::{IndexedCheckedItems, IndexedCheckedList};

use crate::checker_records::{NamespacePlanningError, NamespaceReceiverDemand, NamespaceReceiverRow};

use super::super::super::executable::restore_module_shell;
use super::super::super::{Project, to_cell};

const BODY_FIELD: &[u8] = b"\x29\xa7\x11\x63\xaa\x38";
const CLASS_FIELD: &[u8] = b"\x3a\x2f\x9f\xd2\xcf\x05";
const CALLABLE_FIELD: &[u8] = b"\x50\xaf\x4d\x6d\x0e\x2d";

/// One selected namespace and the exact declaration positions already opened by this request.
pub struct PositionedDeclarations {
    records: IndexedCheckedList,
    positions: DeclarationPositions,
    classes: Option<IndexedCheckedItems>,
    callable_rows: Option<IndexedCheckedItems>,
    opened: BTreeMap<DeclarationPosition, Arc<NamespaceReceiverRow>>,
}

/// Exact identity lookups in the three receiver-facing declaration lists.
struct DeclarationPositions {
    extensions: BTreeMap<HirSourceSpan, (CanonicalSymbolId, usize)>,
    bodies: BTreeMap<CanonicalSymbolId, BodyPositions>,
    callables: BTreeMap<CanonicalSymbolId, usize>,
}

/// An inherited method keeps its first frame, while a callee requires a unique authored definition.
struct BodyPositions {
    first: usize,
    repeated: bool,
}

/// Each position is relative to its own declaration list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DeclarationPosition {
    Body(usize),
    Class(usize),
    Callable(usize),
}

impl PositionedDeclarations {
    /// Admit list offsets and canonical selectors without restoring a declaration.
    pub(super) fn open(
        view: &MappedView,
        source: &str,
        index: DeclarationIndex,
    ) -> Result<Self, NamespacePlanningError> {
        let reader = super::typed::WIRE
            .as_ref()
            .map_err(|why| NamespacePlanningError::Admission(why.clone()))?;
        let records =
            IndexedCheckedList::open(reader, view, b"bodyir", BODY_FIELD).map_err(NamespacePlanningError::Admission)?;
        super::typed::validate_source(&records, source)?;
        Ok(Self {
            records,
            positions: DeclarationPositions::from_index(index),
            classes: None,
            callable_rows: None,
            opened: BTreeMap::new(),
        })
    }

    /// A receiver miss leaves native preparation free to use the bulk reader.
    pub(super) fn is_unopened(&self) -> bool {
        self.opened.is_empty()
    }

    /// Read native scope attachments without reopening this projection's dictionary or field extents.
    pub(super) fn scope_directory(&self) -> Result<super::ScopeDirectory, String> {
        super::typed::read_scope_directory(&self.records)
    }

    /// Resolve an exact receiver selector to its original position and retain the decoded row.
    pub fn read(&mut self, demand: NamespaceReceiverDemand<'_>) -> Result<Option<Arc<NamespaceReceiverRow>>, String> {
        let Some((position, identity)) = self.positions.get(demand) else {
            return Ok(None);
        };
        if let Some(row) = self.opened.get(&position) {
            return Ok(Some(Arc::clone(row)));
        }
        let _read = tracing::trace_span!(
            target: "incan::invocation", "decode_positioned_receiver_declaration",
            declaration = identity.declaration_name.as_str(),
        )
        .entered();
        let row = match position {
            DeclarationPosition::Body(position) => {
                let body = Body::restore(to_cell(self.records.item(position)?)?)?;
                if body.canonical.as_ref() != Some(identity) || !super::is_projected(&body) {
                    return Err("indexed receiver body differs from its checked declaration".into());
                }
                NamespaceReceiverRow::Body(body)
            }
            DeclarationPosition::Class(position) => {
                let classes = Self::sibling(&self.records, &mut self.classes, CLASS_FIELD)?;
                let class = NominalDeclaration::restore(to_cell(classes.item(position)?)?)?;
                if &class.canonical != identity || class.class_inheritance.is_none() {
                    return Err("indexed inherited class differs from its checked declaration".into());
                }
                Self::validate_class(&class)?;
                NamespaceReceiverRow::Extension(class)
            }
            DeclarationPosition::Callable(position) => {
                let callables = Self::sibling(&self.records, &mut self.callable_rows, CALLABLE_FIELD)?;
                let callable = LoafCallable::restore(to_cell(callables.item(position)?)?)?;
                if &callable.canonical != identity {
                    return Err("indexed receiver callee differs from its checked declaration".into());
                }
                NamespaceReceiverRow::Callable(callable)
            }
        };
        let row = Arc::new(row);
        self.opened.insert(position, Arc::clone(&row));
        Ok(Some(row))
    }

    /// Index a sibling list against the same immutable checked projection at first demand.
    fn sibling<'a>(
        records: &IndexedCheckedList,
        cached: &'a mut Option<IndexedCheckedItems>,
        field: &[u8],
    ) -> Result<&'a IndexedCheckedItems, String> {
        if cached.is_none() {
            *cached = Some(records.sibling(field)?);
        }
        cached.as_ref().ok_or_else(|| "missing declaration list".into())
    }

    /// Prove the same required trait fields as the complete checked module reader.
    fn validate_class(class: &NominalDeclaration) -> Result<(), String> {
        for adoption in &class.trait_adoptions {
            incan_semantics_core::executable_representation::validate_required_trait_fields(class, &adoption.fields)
                .map_err(|why| why.to_string())?;
        }
        Ok(())
    }

    /// Finish the native placement by moving opened declarations and restoring only missing positions.
    pub(super) fn finish(self) -> Result<BodyIrModule, String> {
        let Self {
            records,
            opened,
            classes,
            callable_rows,
            ..
        } = self;
        let mut module = restore_module_shell(|field| Ok(to_cell(records.field(true, field)?)?))?;
        let mut bodies = BTreeMap::new();
        let mut nominals = BTreeMap::new();
        let mut callables = BTreeMap::new();
        for (position, row) in opened {
            let row = Arc::try_unwrap(row).map_err(|_| "receiver declaration is still borrowed")?;
            match (position, row) {
                (DeclarationPosition::Body(position), NamespaceReceiverRow::Body(body)) => {
                    bodies.insert(position, body);
                }
                (DeclarationPosition::Class(position), NamespaceReceiverRow::Extension(class)) => {
                    nominals.insert(position, class);
                }
                (DeclarationPosition::Callable(position), NamespaceReceiverRow::Callable(callable)) => {
                    callables.insert(position, callable);
                }
                _ => return Err("receiver declaration disagrees with its roster position".into()),
            }
        }
        module.bodies = Self::finish_list(&records, BODY_FIELD, bodies, records.len(), |position| {
            records.item(position)
        })?;
        module.nominal_declarations = Self::finish_sibling(&records, CLASS_FIELD, nominals, classes)?;
        module.loaf_callables = Self::finish_sibling(&records, CALLABLE_FIELD, callables, callable_rows)?;
        for class in &module.nominal_declarations {
            Self::validate_class(class)?;
        }
        Ok(module)
    }

    /// Keep a bulk read for a list whose rows have not already been opened.
    fn finish_sibling<T: Project>(
        records: &IndexedCheckedList,
        field: &[u8],
        opened: BTreeMap<usize, T>,
        sibling: Option<IndexedCheckedItems>,
    ) -> Result<Vec<T>, String> {
        if let Some(sibling) = sibling {
            Self::finish_list(records, field, opened, sibling.len(), |position| sibling.item(position))
        } else {
            Vec::restore(to_cell(records.field(true, field)?)?)
        }
    }

    /// Fill gaps in ascending authored order, moving already decoded rows directly into their slots.
    fn finish_list<T: Project>(
        records: &IndexedCheckedList,
        field: &[u8],
        mut opened: BTreeMap<usize, T>,
        count: usize,
        item: impl Fn(usize) -> Result<internal_models::NamespaceAtom, String>,
    ) -> Result<Vec<T>, String> {
        if opened.is_empty() {
            return Vec::restore(to_cell(records.field(true, field)?)?);
        }
        (0..count)
            .map(|position| match opened.remove(&position) {
                Some(row) => Ok(row),
                None => T::restore(to_cell(item(position)?)?),
            })
            .collect()
    }
}

impl DeclarationPositions {
    /// Preserve the source roster's first declaration and multiplicity for each canonical key.
    fn from_index(index: DeclarationIndex) -> Self {
        let mut extensions = BTreeMap::new();
        let mut bodies = BTreeMap::<_, BodyPositions>::new();
        let mut callables = BTreeMap::new();
        for (identity, position) in index.extensions {
            extensions
                .entry(identity.declaration_span)
                .or_insert((identity, position));
        }
        for (identity, position) in index.bodies {
            bodies
                .entry(identity)
                .and_modify(|prior| prior.repeated = true)
                .or_insert(BodyPositions {
                    first: position,
                    repeated: false,
                });
        }
        for (identity, position) in index.callables {
            callables.entry(identity).or_insert(position);
        }
        Self {
            extensions,
            bodies,
            callables,
        }
    }

    /// Use the canonical body first for a callee, then consult declaration-only callables.
    fn get(&self, demand: NamespaceReceiverDemand<'_>) -> Option<(DeclarationPosition, &CanonicalSymbolId)> {
        match demand {
            NamespaceReceiverDemand::Extension { clause, declaration }
                if declaration.start <= clause.start && clause.end <= declaration.end =>
            {
                self.extensions
                    .get(&declaration)
                    .map(|(identity, position)| (DeclarationPosition::Class(*position), identity))
            }
            NamespaceReceiverDemand::Method(target) => self
                .bodies
                .get_key_value(target)
                .map(|(identity, positions)| (DeclarationPosition::Body(positions.first), identity)),
            NamespaceReceiverDemand::Parameter(target, _) => self
                .bodies
                .get_key_value(target)
                .filter(|(_, positions)| !positions.repeated)
                .map(|(identity, positions)| (DeclarationPosition::Body(positions.first), identity))
                .or_else(|| {
                    self.callables
                        .get_key_value(target)
                        .map(|(identity, position)| (DeclarationPosition::Callable(*position), identity))
                }),
            NamespaceReceiverDemand::Extension { .. } => None,
        }
    }
}
