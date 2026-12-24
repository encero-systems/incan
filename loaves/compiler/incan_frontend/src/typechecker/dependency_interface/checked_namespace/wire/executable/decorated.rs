//! Decorated bindings travel as their original and checked decorator application.
//!
//! A binding's visible wrapper, its module storage and its replacement initializer are each the original declaration
//! plus parts of that application, so the wire carries the original once, at the wrapper's position in `bodies`, and
//! leaves the storage out of `static_declarations`. Opening the record rebuilds both with the producer's builders.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, DecoratedBinding, DecoratedInitialization, SharedIdentities, StaticDeclaration,
    StaticInitializer,
};

use super::super::{Cell, Project, to_cell};
use crate::body_ir::{DecoratorApplication, decorated_wrapper, replacement_storage};

/// The persisted form of one decorated binding.
#[derive(Debug)]
pub(in super::super) struct DecoratedBindingRow {
    /// Position of the binding's visible frame in `bodies`, where the wire stores its original.
    pub(in super::super) frame: usize,
    /// Position of the binding's module storage in `static_declarations`; a generic binding has none.
    pub(in super::super) storage: Option<usize>,
    /// What the decorator chain adds to the original in the replacement initializer.
    pub(in super::super) application: DecoratorApplication,
    /// The wrapper's own nominal scope, when a projection gives it a different one than the original's.
    pub(in super::super) frame_scope: Option<SharedIdentities>,
}

/// A binding's visible wrapper and the module storage whose initializer evaluates its decorator chain.
pub(in super::super) struct RebuiltBinding {
    pub(in super::super) wrapper: Body,
    pub(in super::super) storage: StaticDeclaration,
}

impl RebuiltBinding {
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
    /// Rebuild the wrapper and storage from the original body that this row's frame position holds on the wire.
    ///
    /// A declaration projection carries no statements: its application has none, and the rebuilt wrapper drops its
    /// own the same way.
    pub(in super::super) fn rebuild(&self, original: &Body) -> Result<RebuiltBinding, String> {
        let projected = self.application.block.stmts.is_empty();
        let initializer = self.application.clone().initializer(original);
        let storage =
            replacement_storage(original, initializer).ok_or("decorated original has no canonical identity")?;
        let mut wrapper = decorated_wrapper(original, &storage).ok_or("decorated replacement is not callable")?;
        if projected {
            wrapper.take_statement_block();
        }
        if let Some(scope) = &self.frame_scope {
            wrapper.named_type_identities = Arc::clone(scope);
        }
        Ok(RebuiltBinding { wrapper, storage })
    }
}

/// Where each decorated binding of a module sits, proven to rebuild exactly before anything is written.
pub(in super::super) struct DecoratedLayout {
    rows: Vec<DecoratedBindingRow>,
    frames: HashMap<usize, usize>,
    storage: BTreeSet<usize>,
}

impl DecoratedLayout {
    /// Locate every binding's wrapper and storage, and check that its row rebuilds both and its initializer.
    pub(in super::super) fn of(module: &BodyIrModule) -> Result<Self, String> {
        let mut layout = Self {
            rows: Vec::with_capacity(module.decorated_bindings.len()),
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
            let mut row = DecoratedBindingRow {
                frame: 0,
                storage,
                application: DecoratorApplication::of(initializer),
                frame_scope: None,
            };
            if row.application.clone().initializer(original) != *initializer {
                return Err("decorated initializer differs from its original and application".into());
            }
            row.frame = layout.frame_of(module, frames.get(identity), original, &mut row)?;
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

    /// Select the unclaimed frame that the row rebuilds exactly, recording the frame's own scope when it differs.
    fn frame_of(
        &self,
        module: &BodyIrModule,
        candidates: Option<&Vec<usize>>,
        original: &Body,
        row: &mut DecoratedBindingRow,
    ) -> Result<usize, String> {
        for &position in candidates.into_iter().flatten() {
            if self.frames.contains_key(&position) {
                continue;
            }
            let frame = &module.bodies[position];
            let scope = &frame.named_type_identities;
            row.frame_scope = (*scope != original.named_type_identities).then(|| Arc::clone(scope));
            if row.rebuild(original)?.wrapper == *frame {
                return Ok(position);
            }
        }
        Err("decorated binding's wrapper differs from its original and application".into())
    }

    /// Project the binding rows in binding order.
    pub(in super::super) fn rows(&self) -> Cell {
        Cell::List(self.rows.iter().map(Project::project).collect())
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
pub(in super::super) fn expand(module: &mut BodyIrModule, rows: Vec<DecoratedBindingRow>) -> Result<(), String> {
    let mut frames = BTreeSet::new();
    let mut storage = BTreeMap::new();
    module.decorated_bindings.reserve(rows.len());
    for row in rows {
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
        } = row.rebuild(frame)?;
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

/// Where an indexed namespace's decorated bindings sit in its frame and storage lists.
pub(in super::super) struct DecoratedPositions {
    frames: HashMap<usize, usize>,
    storage: Vec<(usize, usize)>,
}

/// A position in the module's static declarations, as the indexed record holds it.
pub(in super::super) enum StaticRow {
    /// A declaration the record stores, at this position of its own list.
    Stored(usize),
    /// The module storage of this decorated binding, which the record rebuilds.
    Decorated(usize),
}

impl DecoratedBindingRow {
    /// The `frame` field, read alone to find a binding's original.
    pub(in super::super) const FRAME: &[u8] = b"\x9d\xff\x50\xdf\x08\xc6";
    /// The `storage` field.
    const STORAGE: &[u8] = b"\x49\xa2\x5f\x9f\xee\xfa";
}

impl DecoratedPositions {
    /// Read only each binding row's frame and storage positions.
    pub(in super::super) fn read(
        count: usize,
        field: impl Fn(usize, &[u8]) -> Result<internal_models::NamespaceAtom, String>,
    ) -> Result<Self, String> {
        let mut positions = Self {
            frames: HashMap::with_capacity(count),
            storage: Vec::new(),
        };
        for binding in 0..count {
            let frame = usize::restore(to_cell(field(binding, DecoratedBindingRow::FRAME)?)?)?;
            if positions.frames.insert(frame, binding).is_some() {
                return Err("decorated bindings share a frame".into());
            }
            if let Some(storage) = Option::<usize>::restore(to_cell(field(binding, DecoratedBindingRow::STORAGE)?)?)? {
                positions.storage.push((storage, binding));
            }
        }
        positions.storage.sort_unstable();
        if positions.storage.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err("decorated bindings share a storage declaration".into());
        }
        Ok(positions)
    }

    /// The binding whose wrapper is the frame at this position, if any.
    pub(in super::super) fn binding_at(&self, frame: usize) -> Option<usize> {
        self.frames.get(&frame).copied()
    }

    /// Map a position in the module's static declarations to the record's list or to a decorated binding.
    pub(in super::super) fn static_row(&self, position: usize) -> StaticRow {
        match self.storage.binary_search_by_key(&position, |&(storage, _)| storage) {
            Ok(index) => StaticRow::Decorated(self.storage[index].1),
            Err(before) => StaticRow::Stored(position - before),
        }
    }
}
