//! Request-owned declaration positions shared by receiver checking and native planning, read from the roster directory.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule, LoafCallable, NominalDeclaration};
use incan_semantics_core::emitted_symbol::encode_checked_declaration_bytes;

use crate::body_ir::DecoratorApplication;
use crate::checker_records::{NamespacePlanningError, NamespaceReceiverDemand, NamespaceReceiverRow};

use super::super::super::executable::decorated::{self, DecoratedBindingRow};
use super::super::super::executable::restore_module_shell;
use super::super::super::{Cell, Project};
use super::super::namespace_directory::{
    APPLICATIONS, BODIES, DECORATED_BINDINGS, ExecutableItemAddress, fill_items, kind_field, kind_field_identity,
    open_item,
};
use super::typed::{CALLABLES, Lookup, NOMINALS, RosterEntries, TypedRoster, callable_key, span_key};

/// One selected namespace and the exact declaration positions already opened by this request.
///
/// A demand finds its declaration's position in the roster's sorted lookups, reading one page of a lookup per level
/// when the directory does not hold it whole, and never a whole list.
pub struct PositionedDeclarations {
    typed: Arc<TypedRoster>,
    opened: BTreeMap<DeclarationPosition, Arc<NamespaceReceiverRow>>,
}

/// Each position is relative to its own declaration list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DeclarationPosition {
    Body(usize),
    Class(usize),
    Callable(usize),
}

impl PositionedDeclarations {
    /// Bind the roster's source without opening a declaration.
    pub(super) fn open(typed: Arc<TypedRoster>) -> Result<Self, NamespacePlanningError> {
        typed.check_source()?;
        Ok(Self {
            typed,
            opened: BTreeMap::new(),
        })
    }

    /// A receiver miss leaves native preparation free to use the bulk reader.
    pub(super) fn is_unopened(&self) -> bool {
        self.opened.is_empty()
    }

    /// Resolve an exact receiver selector to its original position and retain the decoded row.
    pub fn read(&mut self, demand: NamespaceReceiverDemand<'_>) -> Result<Option<Arc<NamespaceReceiverRow>>, String> {
        let typed = Arc::clone(&self.typed);
        let entries = typed.entries()?;
        let Some((position, identity)) = Self::locate(&typed, demand)? else {
            return Ok(None);
        };
        if let Some(row) = self.opened.get(&position) {
            return Ok(Some(Arc::clone(row)));
        }
        let _read = tracing::trace_span!(
            target: "incan::invocation", "decode_positioned_receiver_declaration",
            declaration = identity.as_ref().map_or("", |identity| identity.declaration_name.as_str()),
        )
        .entered();
        let row = match position {
            DeclarationPosition::Body(position) => {
                let body = Body::restore(Self::item(&typed, entries, BODIES, position)?)?;
                let body = self.decorated_frame(entries, position, body)?;
                if body.canonical.as_ref() != identity.as_ref() || !super::is_projected(&body) {
                    return Err("indexed receiver body differs from its checked declaration".into());
                }
                NamespaceReceiverRow::Body(body)
            }
            DeclarationPosition::Class(position) => {
                let class = NominalDeclaration::restore(Self::item(&typed, entries, NOMINALS, position)?)?;
                let span = match demand {
                    NamespaceReceiverDemand::Extension { declaration, .. } => Some(declaration),
                    _ => None,
                };
                if Some(class.canonical.declaration_span) != span || class.class_inheritance.is_none() {
                    return Err("indexed inherited class differs from its checked declaration".into());
                }
                Self::validate_class(&class)?;
                NamespaceReceiverRow::Extension(class)
            }
            DeclarationPosition::Callable(position) => {
                let callable = LoafCallable::restore(Self::item(&typed, entries, CALLABLES, position)?)?;
                if Some(&callable.canonical) != identity.as_ref() {
                    return Err("indexed receiver callee differs from its checked declaration".into());
                }
                NamespaceReceiverRow::Callable(callable)
            }
        };
        let row = Arc::new(row);
        self.opened.insert(position, Arc::clone(&row));
        Ok(Some(row))
    }

    /// Find a demand's declaration: its position, and the identity its opened item must carry when the demand names
    /// one. A callee uses the canonical body first, then a declaration-only callable.
    fn locate(
        typed: &TypedRoster,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<(DeclarationPosition, Option<CanonicalSymbolId>)>, String> {
        match demand {
            NamespaceReceiverDemand::ProgramEntry {
                module_path,
                package,
                declaration,
            } => {
                // This is a lookup key, never a new declaration authority. `read` verifies the returned row's
                // checker-owned identity against the exact admitted module and authored declaration.
                let mut expected = CanonicalSymbolId::module_declaration(
                    module_path.to_vec(),
                    incan_lang::lang::conventions::ENTRYPOINT_NAME,
                    incan_semantics_core::SemanticSourceTargetKind::Function,
                    declaration,
                );
                if let Some(package) = package {
                    expected.origin = incan_semantics_core::SymbolOrigin::Package {
                        library: package.to_owned(),
                        module_path: module_path.to_vec(),
                    };
                }
                Ok(typed
                    .find(Lookup::Bodies, &encode_checked_declaration_bytes(&expected))?
                    .map(|(position, _)| (DeclarationPosition::Body(position), Some(expected))))
            }
            NamespaceReceiverDemand::Extension { clause, declaration }
                if declaration.start <= clause.start && clause.end <= declaration.end =>
            {
                Ok(typed
                    .find(Lookup::Extensions, &span_key(&declaration))?
                    .map(|(position, _)| (DeclarationPosition::Class(position), None)))
            }
            NamespaceReceiverDemand::Extension { .. } => Ok(None),
            NamespaceReceiverDemand::Method(target) => Ok(typed
                .find(Lookup::Bodies, &encode_checked_declaration_bytes(target))?
                .map(|(position, _)| (DeclarationPosition::Body(position), Some(target.clone())))),
            NamespaceReceiverDemand::Parameter(target, _) => {
                let key = encode_checked_declaration_bytes(target);
                if let Some((position, false)) = typed.find(Lookup::Bodies, &key)? {
                    return Ok(Some((DeclarationPosition::Body(position), Some(target.clone()))));
                }
                // A Loaf callable is keyed without its position; overloads share the key, and the one whose item names
                // `target` is the callable.
                let position = match typed.find(Lookup::Callables, &callable_key(target))? {
                    None => None,
                    Some((position, false)) => Some(position),
                    Some((_, true)) => {
                        let mut found = None;
                        for position in 0..typed.count(CALLABLES)? {
                            let item = typed.open_item(CALLABLES, &typed.address(CALLABLES, position)?)?;
                            if &LoafCallable::restore(item)?.canonical == target {
                                found = Some(position);
                                break;
                            }
                        }
                        found
                    }
                };
                Ok(position.map(|position| (DeclarationPosition::Callable(position), Some(target.clone()))))
            }
        }
    }

    /// Open the item at `position` of one module list.
    fn item(typed: &TypedRoster, _entries: &RosterEntries, kind: u64, position: usize) -> Result<Cell, String> {
        let address = typed.address(kind, position)?;
        typed.open_item(kind, &address)
    }

    /// Rebuild a decorated binding's wrapper from the original its frame position holds in the roster.
    fn decorated_frame(&mut self, entries: &RosterEntries, position: usize, body: Body) -> Result<Body, String> {
        let Some(row) = self.typed.binding_at(position)? else {
            return Ok(body);
        };
        let stored = DecoratorApplication::restore(Self::item(&self.typed, entries, APPLICATIONS, row.application)?)?;
        Ok(row.rebuild(&stored, &body)?.wrapper)
    }

    /// Prove the same required trait fields as the complete checked module reader.
    fn validate_class(class: &NominalDeclaration) -> Result<(), String> {
        for adoption in &class.trait_adoptions {
            incan_semantics_core::executable_representation::validate_required_trait_fields(class, &adoption.fields)
                .map_err(|why| why.to_string())?;
        }
        Ok(())
    }

    /// Finish the native placement: open every item not already opened in one demand, and move the opened
    /// declarations into their positions.
    pub(super) fn finish(self) -> Result<BodyIrModule, String> {
        let Self { typed, opened, .. } = self;
        let (addresses, mut shell) = typed.all_items()?;
        let decorated_frames: BTreeSet<usize> = match shell.iter().find(|(identity, _)| *identity == DECORATED_BINDINGS)
        {
            Some((_, Cell::List(rows))) => rows
                .iter()
                .map(|row| DecoratedBindingRow::positions(row).map(|(frame, _)| frame))
                .collect::<Result<_, String>>()?,
            _ => return Err("planning roster omits its decorated bindings".into()),
        };
        let mut bodies = BTreeMap::new();
        let mut nominals = BTreeMap::new();
        let mut callables = BTreeMap::new();
        for (position, row) in opened {
            let row = Arc::try_unwrap(row).map_err(|_| "receiver declaration is still borrowed")?;
            match (position, row) {
                // A decorated frame was opened as its wrapper; the roster item holds its original.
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
        let mut counts = BTreeMap::<u64, usize>::new();
        let mut wanted = Vec::new();
        for address in &addresses {
            let Ok(kind) = kind_field(&address.kind) else {
                continue;
            };
            let count = counts.entry(kind).or_default();
            let position = *count;
            *count += 1;
            let opened = match kind {
                BODIES => bodies.contains_key(&position),
                NOMINALS => nominals.contains_key(&position),
                CALLABLES => callables.contains_key(&position),
                _ => false,
            };
            if !opened {
                wanted.push((kind, position, address));
            }
        }
        let addresses: Vec<&ExecutableItemAddress> = wanted.iter().map(|(_, _, address)| *address).collect();
        let supplied = typed.fetch(&addresses)?;
        let mut lists: [BTreeMap<usize, Cell>; 3] = Default::default();
        let (mut others, mut other_bytes) = (Vec::new(), Vec::new());
        for ((kind, position, address), bytes) in wanted.into_iter().zip(supplied) {
            let list = match kind {
                BODIES => &mut lists[0],
                NOMINALS => &mut lists[1],
                CALLABLES => &mut lists[2],
                _ => {
                    others.push(address);
                    other_bytes.push(bytes);
                    continue;
                }
            };
            list.insert(position, open_item(kind, &bytes, typed.source())?);
        }
        fill_items(&mut shell, &others, other_bytes, typed.source())?;
        let (mut module, decorated_rows) = restore_module_shell(|identity| {
            let identity = kind_field_identity(identity)?;
            shell
                .iter()
                .find(|(candidate, _)| *candidate == identity)
                .map(|(_, cell)| cell.clone())
                .ok_or_else(|| "planning roster omits a module field".into())
        })?;
        let [body_cells, nominal_cells, callable_cells] = lists;
        module.bodies = Self::finish_list(bodies, body_cells, typed.count(BODIES)?)?;
        module.nominal_declarations = Self::finish_list(nominals, nominal_cells, typed.count(NOMINALS)?)?;
        module.loaf_callables = Self::finish_list(callables, callable_cells, typed.count(CALLABLES)?)?;
        for class in &module.nominal_declarations {
            Self::validate_class(class)?;
        }
        decorated::expand(&mut module, decorated_rows)?;
        Ok(module)
    }

    /// Fill each position from its opened declaration or its item, in ascending authored order.
    fn finish_list<T: Project>(
        mut opened: BTreeMap<usize, T>,
        mut cells: BTreeMap<usize, Cell>,
        count: usize,
    ) -> Result<Vec<T>, String> {
        (0..count)
            .map(|position| match opened.remove(&position) {
                Some(row) => Ok(row),
                None => T::restore(
                    cells
                        .remove(&position)
                        .ok_or("planning roster omits a declaration item")?,
                ),
            })
            .collect()
    }
}
