//! Decorated bindings travel as their original and checked decorator application.
//!
//! A binding's visible wrapper, its module storage and its replacement initializer are each the original declaration
//! plus parts of that application, so the wire carries the original once, at the wrapper's position in `bodies`, and
//! leaves the storage out of `static_declarations`. Opening the record rebuilds both with the producer's builders.
//!
//! The module stores each distinct application once. An application is stored relative to its original: the original's
//! identity appears with an empty name and its spans count from the original's start, so every function one decorator
//! applies to in the same way shares one stored application, and a binding's row stays the same size whatever its
//! decorator does.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, DecoratedBinding, DecoratedInitialization, SharedIdentities, StaticDeclaration,
    StaticInitializer,
};

use super::super::{Cell, Project};
use crate::body_ir::{DecoratorApplication, decorated_wrapper, replacement_storage};

/// The persisted form of one decorated binding.
#[derive(Debug)]
pub(in super::super) struct DecoratedBindingRow {
    /// Position of the binding's visible frame in `bodies`, where the wire stores its original.
    pub(in super::super) frame: usize,
    /// Position of the binding's module storage in `static_declarations`; a generic binding has none.
    pub(in super::super) storage: Option<usize>,
    /// Position in the module's stored applications of what the decorator chain adds to the original.
    pub(in super::super) application: usize,
    /// Whether that application is stored relative to the original; one that cannot be is stored as it is.
    pub(in super::super) relative: bool,
    /// The wrapper's own nominal scope, when a projection gives it a different one than the original's.
    pub(in super::super) frame_scope: Option<SharedIdentities>,
}

/// A restored module's binding rows and the distinct applications they point at.
#[derive(Debug, Default)]
pub(in super::super) struct DecoratedRows {
    pub(in super::super) rows: Vec<DecoratedBindingRow>,
    pub(in super::super) applications: Vec<DecoratorApplication>,
}

/// A binding's visible wrapper and the module storage whose initializer evaluates its decorator chain.
pub(in super::super) struct RebuiltBinding {
    pub(in super::super) wrapper: Body,
    pub(in super::super) storage: StaticDeclaration,
}

impl RebuiltBinding {
    /// Rebuild the wrapper and storage from the application a binding applies to its original.
    ///
    /// A declaration projection carries no statements: its application has none, and the rebuilt wrapper drops its
    /// own the same way.
    fn applied(application: DecoratorApplication, original: &Body) -> Result<Self, String> {
        let projected = application.block.stmts.is_empty();
        let initializer = application.initializer(original);
        let storage =
            replacement_storage(original, initializer).ok_or("decorated original has no canonical identity")?;
        let mut wrapper = decorated_wrapper(original, &storage).ok_or("decorated replacement is not callable")?;
        if projected {
            wrapper.take_statement_block();
        }
        Ok(Self { wrapper, storage })
    }

    /// Take the replacement initializer out of the storage declaration.
    pub(in super::super) fn initializer(self) -> Result<Body, String> {
        computed_initializer(self.storage)
    }
}

/// The replacement initializer that a rebuilt storage declaration computes.
fn computed_initializer(storage: StaticDeclaration) -> Result<Body, String> {
    match storage.initial {
        StaticInitializer::Computed(initializer) => Ok(*initializer),
        _ => Err("decorated storage has no computed initializer".into()),
    }
}

impl DecoratedBindingRow {
    /// Rebuild the wrapper and storage from the original body that this row's frame position holds on the wire, and
    /// `stored`, the application at this row's position in the module's stored applications.
    pub(in super::super) fn rebuild(
        &self,
        stored: &DecoratorApplication,
        original: &Body,
    ) -> Result<RebuiltBinding, String> {
        let application = if self.relative {
            placed(stored, original, Placement::Absolute).ok_or("decorator application does not fit its original")?
        } else {
            stored.clone()
        };
        let mut rebuilt = RebuiltBinding::applied(application, original)?;
        if let Some(scope) = &self.frame_scope {
            rebuilt.wrapper.named_type_identities = Arc::clone(scope);
        }
        Ok(rebuilt)
    }
}

/// Where each decorated binding of a module sits, proven to rebuild exactly before anything is written.
pub(in super::super) struct DecoratedLayout {
    rows: Vec<DecoratedBindingRow>,
    applications: StoredApplications,
    frames: HashMap<usize, usize>,
    storage: BTreeSet<usize>,
}

impl DecoratedLayout {
    /// Locate every binding's wrapper and storage, and check that its row rebuilds both and its initializer.
    pub(in super::super) fn of(module: &BodyIrModule) -> Result<Self, String> {
        let mut layout = Self {
            rows: Vec::with_capacity(module.decorated_bindings.len()),
            applications: StoredApplications::default(),
            frames: HashMap::new(),
            storage: BTreeSet::new(),
        };
        if module.decorated_bindings.is_empty() {
            return Ok(layout);
        }
        let frames = by_identity(module.bodies.iter().map(|body| body.canonical.as_ref()));
        let statics = by_identity(
            module
                .static_declarations
                .iter()
                .map(|declaration| Some(&declaration.canonical)),
        );
        for binding in &module.decorated_bindings {
            let original = &binding.original_body;
            let identity = original
                .canonical
                .as_ref()
                .ok_or("decorated original has no canonical identity")?;
            let (storage, initializer) = match (&binding.initialization, &binding.initializer) {
                (DecoratedInitialization::PerInstantiation, Some(initializer)) => (None, initializer.as_ref()),
                (DecoratedInitialization::ModuleStorage, None) => {
                    let (position, initializer) = layout.storage_of(module, statics.get(identity))?;
                    (Some(position), initializer)
                }
                _ => return Err("decorated binding has an invalid initialization".into()),
            };
            // The application is placed into its stored form and back once, and rebuilt once: the rebuild checks the
            // initializer here and each candidate frame in `frame_of`.
            let application = DecoratorApplication::of(initializer);
            let (stored, relative, rebuilt) = match relative_application(&application, original) {
                Some(relative) => (relative, true, RebuiltBinding::applied(application, original)?),
                None => (
                    application.clone(),
                    false,
                    RebuiltBinding::applied(application, original)?,
                ),
            };
            let RebuiltBinding {
                mut wrapper,
                storage: rebuilt,
            } = rebuilt;
            if !matches!(&rebuilt.initial, StaticInitializer::Computed(rebuilt) if **rebuilt == *initializer) {
                return Err("decorated initializer differs from its original and application".into());
            }
            let mut row = DecoratedBindingRow {
                frame: 0,
                storage,
                application: layout.applications.position(stored),
                relative,
                frame_scope: None,
            };
            row.frame = layout.frame_of(module, frames.get(identity), &mut wrapper, original, &mut row)?;
            layout.frames.insert(row.frame, layout.rows.len());
            if let Some(position) = row.storage {
                layout.storage.insert(position);
            }
            layout.rows.push(row);
        }
        Ok(layout)
    }

    /// Select the unclaimed static declared for this original whose type is its computed initializer's; the caller
    /// checks that initializer against the original.
    fn storage_of<'a>(
        &self,
        module: &'a BodyIrModule,
        candidates: Option<&Vec<usize>>,
    ) -> Result<(usize, &'a Body), String> {
        candidates
            .into_iter()
            .flatten()
            .filter(|position| !self.storage.contains(position))
            .find_map(|&position| {
                let declaration = &module.static_declarations[position];
                match &declaration.initial {
                    StaticInitializer::Computed(initializer) if declaration.ty == initializer.return_type => {
                        Some((position, initializer.as_ref()))
                    }
                    _ => None,
                }
            })
            .ok_or_else(|| "decorated binding has no module storage".into())
    }

    /// Select the unclaimed frame that the row's rebuilt `wrapper` equals, recording the frame's own scope when it
    /// differs from the original's. Only the wrapper's scope changes between candidates.
    fn frame_of(
        &self,
        module: &BodyIrModule,
        candidates: Option<&Vec<usize>>,
        wrapper: &mut Body,
        original: &Body,
        row: &mut DecoratedBindingRow,
    ) -> Result<usize, String> {
        let rebuilt_scope = Arc::clone(&wrapper.named_type_identities);
        for &position in candidates.into_iter().flatten() {
            if self.frames.contains_key(&position) {
                continue;
            }
            let frame = &module.bodies[position];
            let scope = &frame.named_type_identities;
            row.frame_scope = (*scope != original.named_type_identities).then(|| Arc::clone(scope));
            wrapper.named_type_identities = Arc::clone(row.frame_scope.as_ref().unwrap_or(&rebuilt_scope));
            if *wrapper == *frame {
                return Ok(position);
            }
        }
        Err("decorated binding's wrapper differs from its original and application".into())
    }

    /// Project the binding rows in binding order.
    pub(in super::super) fn rows(&self) -> Cell {
        Cell::List(self.rows.iter().map(Project::project).collect())
    }

    /// Project the distinct stored applications in first-use order.
    pub(in super::super) fn applications(&self) -> Cell {
        Cell::List(self.applications.stored.iter().map(Project::project).collect())
    }

    /// Project the frames, with each binding's original at its wrapper's position.
    pub(in super::super) fn bodies(&self, module: &BodyIrModule) -> Cell {
        Cell::List(
            module
                .bodies
                .iter()
                .enumerate()
                .map(|(position, body)| match self.frames.get(&position) {
                    Some(&binding) => module.decorated_bindings[binding].original_body.project(),
                    None => body.project(),
                })
                .collect(),
        )
    }

    /// Project the static declarations other than the decorated storage.
    pub(in super::super) fn statics(&self, module: &BodyIrModule) -> Cell {
        Cell::List(
            module
                .static_declarations
                .iter()
                .enumerate()
                .filter(|(position, _)| !self.storage.contains(position))
                .map(|(_, declaration)| declaration.project())
                .collect(),
        )
    }
}

/// Group list positions by canonical identity, in list order.
fn by_identity<'a>(
    identities: impl Iterator<Item = Option<&'a CanonicalSymbolId>>,
) -> HashMap<&'a CanonicalSymbolId, Vec<usize>> {
    let mut positions = HashMap::<_, Vec<usize>>::new();
    for (position, identity) in identities.enumerate() {
        if let Some(identity) = identity {
            positions.entry(identity).or_default().push(position);
        }
    }
    positions
}

/// Complete a restored module: rebuild each wrapper at its frame and each storage at its position, and the bindings.
pub(in super::super) fn expand(module: &mut BodyIrModule, decorated: DecoratedRows) -> Result<(), String> {
    let DecoratedRows { rows, applications } = decorated;
    let mut frames = BTreeSet::new();
    let mut storage = BTreeMap::new();
    module.decorated_bindings.reserve(rows.len());
    for row in rows {
        let stored = applications
            .get(row.application)
            .ok_or("decorated binding names no stored application")?;
        if !frames.insert(row.frame) {
            return Err("decorated bindings share a frame".into());
        }
        let frame = module
            .bodies
            .get_mut(row.frame)
            .ok_or("decorated binding frame is outside the module")?;
        let RebuiltBinding {
            wrapper,
            storage: declaration,
        } = row.rebuild(stored, frame)?;
        let original = std::mem::replace(frame, wrapper);
        let binding = match row.storage {
            Some(position) => {
                if storage.insert(position, declaration).is_some() {
                    return Err("decorated bindings share a storage declaration".into());
                }
                DecoratedBinding {
                    original_body: original,
                    initializer: None,
                    initialization: DecoratedInitialization::ModuleStorage,
                }
            }
            None => DecoratedBinding {
                initializer: Some(Box::new(computed_initializer(declaration)?)),
                original_body: original,
                initialization: DecoratedInitialization::PerInstantiation,
            },
        };
        module.decorated_bindings.push(binding);
    }
    if storage.is_empty() {
        return Ok(());
    }
    let stored = std::mem::take(&mut module.static_declarations);
    let mut merged = Vec::with_capacity(stored.len() + storage.len());
    let mut stored = stored.into_iter();
    for (position, declaration) in storage {
        while merged.len() < position {
            merged.push(stored.next().ok_or("decorated storage is outside the module")?);
        }
        merged.push(declaration);
    }
    merged.extend(stored);
    module.static_declarations = merged;
    Ok(())
}

impl DecoratedBindingRow {
    /// The `frame` field identity.
    const FRAME: u64 = 0x9dff50df08c6;
    /// The `storage` field identity.
    const STORAGE: u64 = 0x49a25f9feefa;

    /// The frame and storage positions of a projected row, read without restoring the rest of it.
    pub(in super::super) fn positions(row: &Cell) -> Result<(usize, Option<usize>), String> {
        let Cell::Record(fields) = row else {
            return Err("expected decorated binding row".into());
        };
        let field = |identity: u64| {
            fields
                .iter()
                .find(|(candidate, _)| *candidate == identity)
                .map(|(_, cell)| cell.clone())
                .ok_or("decorated binding row omits a field")
        };
        Ok((
            usize::restore(field(Self::FRAME)?)?,
            Option::<usize>::restore(field(Self::STORAGE)?)?,
        ))
    }
}

/// The distinct applications of a module's bindings, each stored once, in first-use order.
#[derive(Default)]
struct StoredApplications {
    stored: Vec<DecoratorApplication>,
    /// Stored positions by a hash of their projection; equal applications share a hash.
    by_hash: HashMap<u64, Vec<usize>>,
}

impl StoredApplications {
    /// The position of an equal stored application, storing this one first when there is none.
    fn position(&mut self, application: DecoratorApplication) -> usize {
        let mut hasher = DefaultHasher::new();
        hash_cell(&application.project(), &mut hasher);
        let candidates = self.by_hash.entry(hasher.finish()).or_default();
        if let Some(&position) = candidates
            .iter()
            .find(|&&position| self.stored[position] == application)
        {
            return position;
        }
        let position = self.stored.len();
        candidates.push(position);
        self.stored.push(application);
        position
    }
}

/// Hash a projected cell as its value, as the debug text it replaces did: a float by its bits, so a zero of either sign
/// hashes apart and is only not shared.
fn hash_cell(cell: &Cell, hasher: &mut DefaultHasher) {
    std::mem::discriminant(cell).hash(hasher);
    match cell {
        Cell::Text(text) => text.hash(hasher),
        Cell::Binary(bytes) => bytes.hash(hasher),
        Cell::Boolean(value) => value.hash(hasher),
        Cell::Signed(value) => value.hash(hasher),
        Cell::Unsigned(value) => value.hash(hasher),
        Cell::WideSigned(value) => value.hash(hasher),
        Cell::WideUnsigned(value) => value.hash(hasher),
        Cell::Float(value) => value.to_bits().hash(hasher),
        Cell::None => {}
        Cell::Some(inner) => hash_cell(inner, hasher),
        Cell::List(items) | Cell::Tuple(items) => {
            items.len().hash(hasher);
            items.iter().for_each(|item| hash_cell(item, hasher));
        }
        Cell::Map(entries) => {
            entries.len().hash(hasher);
            for (key, value) in entries {
                hash_cell(key, hasher);
                hash_cell(value, hasher);
            }
        }
        Cell::Record(fields) | Cell::Variant(_, fields) => {
            if let Cell::Variant(tag, _) = cell {
                tag.hash(hasher);
            }
            fields.len().hash(hasher);
            for (id, value) in fields {
                id.hash(hasher);
                hash_cell(value, hasher);
            }
        }
    }
}

/// The direction of a [`placed`] application.
#[derive(Clone, Copy, PartialEq)]
enum Placement {
    /// From the application a binding applies to the one stored relative to its original.
    Relative,
    /// From the stored application back to the one its binding applies.
    Absolute,
}

/// The application's form relative to its original, when it converts back exactly; else it is stored as it is.
fn relative_application(application: &DecoratorApplication, original: &Body) -> Option<DecoratorApplication> {
    placed(application, original, Placement::Relative)
        .filter(|relative| placed(relative, original, Placement::Absolute).as_ref() == Some(application))
}

/// Move an application between its absolute and its stored relative form against `original`.
///
/// Only the original's identity and the authored spans change. The original's identity is stored with an empty name
/// and its own spans relative; another declaration's identity stays as it is. Every other authored span (one without
/// an expansion) moves by the original's start. `None` when the original has no identity.
fn placed(application: &DecoratorApplication, original: &Body, placement: Placement) -> Option<DecoratorApplication> {
    let identity = original.canonical.as_ref()?.project();
    let base = u64::try_from(original.span.start).ok()?;
    let mut stored = identity.clone();
    if let Cell::Record(fields) = &mut stored {
        for (id, value) in fields.iter_mut() {
            *value = match std::mem::replace(value, Cell::None) {
                Cell::Text(_) if *id == DECLARATION_NAME => Cell::Text(String::new()),
                other => place_cell(other, &CellPlacement::spans(base, Placement::Relative)),
            };
        }
    }
    let (from, to) = match placement {
        Placement::Relative => (identity, stored),
        Placement::Absolute => (stored, identity),
    };
    let how = CellPlacement {
        identity: (&from, &to),
        ..CellPlacement::spans(base, placement)
    };
    DecoratorApplication::restore(place_cell(application.project(), &how)).ok()
}

/// The member identities of a canonical identity, in projection order, and of its declaration name: the one list
/// the identity's projection writes.
const CANONICAL_FIELDS: [u64; 6] = super::super::declarations::CANONICAL_FIELDS;
const DECLARATION_NAME: u64 = CANONICAL_FIELDS[2];

/// What [`place_cell`] moves: the original's identity cell into its other form, and authored spans by its start.
struct CellPlacement<'a> {
    identity: (&'a Cell, &'a Cell),
    base: u64,
    placement: Placement,
}

impl CellPlacement<'static> {
    /// Move spans only.
    fn spans(base: u64, placement: Placement) -> Self {
        Self {
            identity: (&Cell::None, &Cell::None),
            base,
            placement,
        }
    }
}

/// Move one projected cell, and every cell inside it, as [`placed`] describes. Offsets wrap, so the two directions
/// always invert each other.
fn place_cell(cell: Cell, how: &CellPlacement<'_>) -> Cell {
    let all = |items: Vec<Cell>| items.into_iter().map(|item| place_cell(item, how)).collect();
    match cell {
        Cell::Record(fields) => {
            let ids: Vec<u64> = fields.iter().map(|(id, _)| *id).collect();
            if ids == crate::typechecker::source_span_field_ids() {
                return Cell::Record(place_span(fields, how));
            }
            if ids == CANONICAL_FIELDS {
                let cell = Cell::Record(fields);
                return if cell == *how.identity.0 {
                    how.identity.1.clone()
                } else {
                    cell
                };
            }
            Cell::Record(
                fields
                    .into_iter()
                    .map(|(id, value)| (id, place_cell(value, how)))
                    .collect(),
            )
        }
        Cell::Variant(id, fields) => Cell::Variant(
            id,
            fields
                .into_iter()
                .map(|(id, value)| (id, place_cell(value, how)))
                .collect(),
        ),
        Cell::Some(inner) => Cell::Some(Box::new(place_cell(*inner, how))),
        Cell::List(items) => Cell::List(all(items)),
        Cell::Tuple(items) => Cell::Tuple(all(items)),
        Cell::Map(entries) => Cell::Map(
            entries
                .into_iter()
                .map(|(key, value)| (place_cell(key, how), place_cell(value, how)))
                .collect(),
        ),
        other => other,
    }
}

/// Move an authored span's start and end by the original's start; a generated span stays.
fn place_span(fields: Vec<(u64, Cell)>, how: &CellPlacement<'_>) -> Vec<(u64, Cell)> {
    if !matches!(fields.last(), Some((_, Cell::None))) {
        return fields;
    }
    fields
        .into_iter()
        .map(|(id, value)| match value {
            Cell::Unsigned(offset) => {
                let moved = match how.placement {
                    Placement::Relative => offset.wrapping_sub(how.base),
                    Placement::Absolute => offset.wrapping_add(how.base),
                };
                (id, Cell::Unsigned(moved))
            }
            value => (id, value),
        })
        .collect()
}
