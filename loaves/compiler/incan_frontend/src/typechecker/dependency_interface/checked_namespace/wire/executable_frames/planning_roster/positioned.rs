//! Request-owned declaration ranges shared by receiver checking and native planning.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_semantics_core::body_ir::{Body, BodyIrModule, ClassInheritance, LoafCallable, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};
use internal_models::MappedView;
use internal_models_native::namespace_rows::{IndexedCheckedItems, IndexedCheckedList};

use crate::body_ir::DecoratorApplication;
use crate::checker_records::{NamespacePlanningError, NamespaceReceiverDemand, NamespaceReceiverRow};

use super::super::super::executable::decorated::{self, DecoratedBindingRow, DecoratedPositions};
use super::super::super::executable::restore_module_shell;
use super::super::super::{Project, to_cell};

const BODY_FIELD: &[u8] = b"\x29\xa7\x11\x63\xaa\x38";
const CLASS_FIELD: &[u8] = b"\x3a\x2f\x9f\xd2\xcf\x05";
const CALLABLE_FIELD: &[u8] = b"\x50\xaf\x4d\x6d\x0e\x2d";
const CANONICAL_FIELD: &[u8] = b"\x0d\xee\xb8\xfa\x1d\xbb";
const INHERITANCE_FIELD: &[u8] = b"\xa9\x79\xb0\x14\x16\x76";
const DECORATED_FIELD: &[u8] = b"\x68\xa7\x53\xa7\x1d\x25";
const APPLICATIONS_FIELD: &[u8] = b"\xec\x8c\xb9\x0e\x59\x96";

/// One selected namespace and the exact declaration positions already opened by this request.
pub struct PositionedDeclarations {
    records: IndexedCheckedList,
    positions: DeclarationPositions,
    classes: Option<IndexedCheckedItems>,
    callable_rows: Option<IndexedCheckedItems>,
    decorated: Option<(IndexedCheckedItems, IndexedCheckedItems, DecoratedPositions)>,
    opened: BTreeMap<DeclarationPosition, Arc<NamespaceReceiverRow>>,
}

/// Exact identity lookups in the three receiver-facing declaration lists.
///
/// Each lookup reads only the identity fields of its own list's rows, at the first demand that consults it.
#[derive(Default)]
struct DeclarationPositions {
    extensions: Option<BTreeMap<HirSourceSpan, (CanonicalSymbolId, usize)>>,
    bodies: Option<BTreeMap<CanonicalSymbolId, BodyPositions>>,
    callables: Option<BTreeMap<CanonicalSymbolId, usize>>,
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
    /// Admit list offsets without restoring a declaration.
    pub(super) fn open(view: &MappedView, source: &str) -> Result<Self, NamespacePlanningError> {
        let reader = super::typed::WIRE
            .as_ref()
            .map_err(|why| NamespacePlanningError::Admission(why.clone()))?;
        let records =
            IndexedCheckedList::open(reader, view, b"bodyir", BODY_FIELD).map_err(NamespacePlanningError::Admission)?;
        super::typed::validate_source(&records, source)?;
        Ok(Self {
            records,
            positions: DeclarationPositions::default(),
            classes: None,
            callable_rows: None,
            decorated: None,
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
        self.positions
            .prepare(demand, &self.records, &mut self.classes, &mut self.callable_rows)?;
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
                let body = Self::decorated_frame(&self.records, &mut self.decorated, position, body)?;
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

    /// Rebuild a decorated binding's wrapper from the original its frame position holds in the roster.
    fn decorated_frame(
        records: &IndexedCheckedList,
        decorated: &mut Option<(IndexedCheckedItems, IndexedCheckedItems, DecoratedPositions)>,
        position: usize,
        body: Body,
    ) -> Result<Body, String> {
        if decorated.is_none() {
            let rows = records.sibling(DECORATED_FIELD)?;
            let positions = DecoratedPositions::read(rows.len(), |binding, field| rows.item_field(binding, field))?;
            *decorated = Some((rows, records.sibling(APPLICATIONS_FIELD)?, positions));
        }
        let Some((rows, applications, positions)) = decorated.as_ref() else {
            return Err("missing decorated binding rows".into());
        };
        let Some(binding) = positions.binding_at(position) else {
            return Ok(body);
        };
        let row = DecoratedBindingRow::restore(to_cell(rows.item(binding)?)?)?;
        let stored = DecoratorApplication::restore(to_cell(applications.item(row.application)?)?)?;
        Ok(row.rebuild(&stored, &body)?.wrapper)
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
        let (mut module, decorated_rows) = restore_module_shell(|field| Ok(to_cell(records.field(true, field)?)?))?;
        let decorated_frames: BTreeSet<usize> = decorated_rows.rows.iter().map(|row| row.frame).collect();
        let mut bodies = BTreeMap::new();
        let mut nominals = BTreeMap::new();
        let mut callables = BTreeMap::new();
        for (position, row) in opened {
            let row = Arc::try_unwrap(row).map_err(|_| "receiver declaration is still borrowed")?;
            match (position, row) {
                // A decorated frame was opened as its wrapper; the roster row holds its original.
                (DeclarationPosition::Body(position), NamespaceReceiverRow::Body(body))
                    if !decorated_frames.contains(&position) =>
                {
                    bodies.insert(position, body);
                }
                (DeclarationPosition::Body(_), NamespaceReceiverRow::Body(_)) => {}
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
        decorated::expand(&mut module, decorated_rows)?;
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
    /// Index the lists this demand consults; a callee reaches declaration-only callables only without a unique body.
    fn prepare(
        &mut self,
        demand: NamespaceReceiverDemand<'_>,
        records: &IndexedCheckedList,
        classes: &mut Option<IndexedCheckedItems>,
        callables: &mut Option<IndexedCheckedItems>,
    ) -> Result<(), String> {
        match demand {
            NamespaceReceiverDemand::Extension { clause, declaration }
                if self.extensions.is_none() && declaration.start <= clause.start && clause.end <= declaration.end =>
            {
                let classes = PositionedDeclarations::sibling(records, classes, CLASS_FIELD)?;
                self.extensions = Some(Self::extensions(classes)?);
            }
            NamespaceReceiverDemand::Method(_) | NamespaceReceiverDemand::Parameter(..) if self.bodies.is_none() => {
                self.bodies = Some(Self::bodies(records)?);
            }
            _ => {}
        }
        if let NamespaceReceiverDemand::Parameter(target, _) = demand
            && self.callables.is_none()
            && self
                .bodies
                .as_ref()
                .and_then(|bodies| bodies.get(target))
                .is_none_or(|positions| positions.repeated)
        {
            let callables = PositionedDeclarations::sibling(records, callables, CALLABLE_FIELD)?;
            self.callables = Some(Self::callables(callables)?);
        }
        Ok(())
    }

    /// Key each inheriting class by its declaration span, keeping the first class at a span.
    fn extensions(
        classes: &IndexedCheckedItems,
    ) -> Result<BTreeMap<HirSourceSpan, (CanonicalSymbolId, usize)>, String> {
        let mut extensions = BTreeMap::new();
        for position in 0..classes.len() {
            let inheritance = classes.item_field(position, INHERITANCE_FIELD)?;
            if Option::<ClassInheritance>::restore(to_cell(inheritance)?)?.is_none() {
                continue;
            }
            let identity = CanonicalSymbolId::restore(to_cell(classes.item_field(position, CANONICAL_FIELD)?)?)?;
            extensions
                .entry(identity.declaration_span)
                .or_insert((identity, position));
        }
        Ok(extensions)
    }

    /// Keep each canonical body's first frame and whether another frame shares its identity.
    fn bodies(records: &IndexedCheckedList) -> Result<BTreeMap<CanonicalSymbolId, BodyPositions>, String> {
        let mut bodies = BTreeMap::<_, BodyPositions>::new();
        for position in 0..records.len() {
            let identity = records.item_field(position, CANONICAL_FIELD)?;
            let Some(identity) = Option::<CanonicalSymbolId>::restore(to_cell(identity)?)? else {
                continue;
            };
            bodies
                .entry(identity)
                .and_modify(|prior| prior.repeated = true)
                .or_insert(BodyPositions {
                    first: position,
                    repeated: false,
                });
        }
        Ok(bodies)
    }

    /// Keep the first declaration-only callable for each canonical identity.
    fn callables(callables: &IndexedCheckedItems) -> Result<BTreeMap<CanonicalSymbolId, usize>, String> {
        let mut positions = BTreeMap::new();
        for position in 0..callables.len() {
            let identity = CanonicalSymbolId::restore(to_cell(callables.item_field(position, CANONICAL_FIELD)?)?)?;
            positions.entry(identity).or_insert(position);
        }
        Ok(positions)
    }

    /// Use the canonical body first for a callee, then consult declaration-only callables.
    fn get(&self, demand: NamespaceReceiverDemand<'_>) -> Option<(DeclarationPosition, &CanonicalSymbolId)> {
        match demand {
            NamespaceReceiverDemand::Extension { clause, declaration }
                if declaration.start <= clause.start && clause.end <= declaration.end =>
            {
                self.extensions
                    .as_ref()?
                    .get(&declaration)
                    .map(|(identity, position)| (DeclarationPosition::Class(*position), identity))
            }
            NamespaceReceiverDemand::Method(target) => self
                .bodies
                .as_ref()?
                .get_key_value(target)
                .map(|(identity, positions)| (DeclarationPosition::Body(positions.first), identity)),
            NamespaceReceiverDemand::Parameter(target, _) => self
                .bodies
                .as_ref()?
                .get_key_value(target)
                .filter(|(_, positions)| !positions.repeated)
                .map(|(identity, positions)| (DeclarationPosition::Body(positions.first), identity))
                .or_else(|| {
                    self.callables
                        .as_ref()?
                        .get_key_value(target)
                        .map(|(identity, position)| (DeclarationPosition::Callable(*position), identity))
                }),
            NamespaceReceiverDemand::Extension { .. } => None,
        }
    }
}
