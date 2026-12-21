//! The declarations of a module's context, found by checked identity.
//!
//! Settling a module's types reads the inputs, results and layouts of the few context declarations that its bodies
//! name. A unit indexes its loaded Loaves once for all modules, and derives a declaration's facts when a module first
//! reads them.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::nominal_carriers::{ConstructorCarrier, ReturnCarrier};
use super::trait_returns::{self, ReturnSignature};
use super::trait_values::{self, TraitInputs};
use super::{CanonicalSymbolId, ContextModules, bir};
use incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX;

/// The nominal types and trait implementations of a run of modules, and the frames that declare their callables.
#[derive(Default)]
pub(super) struct DeclarationTable<'a> {
    frames: HashMap<&'a CanonicalSymbolId, DeclaredFrame<'a>>,
    nominals: HashMap<&'a CanonicalSymbolId, DeclaredNominal<'a>>,
    /// Every nominal in declaration order, and the positions of each carrier key once a lookup needs them.
    nominal_order: Vec<&'a bir::NominalDeclaration>,
    nominal_carriers: OnceLock<HashMap<String, Vec<usize>>>,
    /// Trait implementations by their owner, then by the trait's method.
    implementations: HashMap<&'a CanonicalSymbolId, HashMap<&'a CanonicalSymbolId, Vec<&'a bir::TraitImplementation>>>,
}

/// The frames that declare one callable. Modules can hold copies, of which each reader selects the first or the last.
struct DeclaredFrame<'a> {
    first: &'a bir::Body,
    last: &'a bir::Body,
    trait_inputs: Option<TraitInputs>,
    signature: OnceLock<ReturnSignature>,
    result: OnceLock<ReturnCarrier>,
}

/// The copies of one nominal declaration, with the field types that a construction of it reads.
struct DeclaredNominal<'a> {
    first: &'a bir::NominalDeclaration,
    last: &'a bir::NominalDeclaration,
    constructor: OnceLock<ConstructorCarrier>,
}

impl<'a> DeclarationTable<'a> {
    /// Add the declarations of one module.
    pub(super) fn add_module(&mut self, module: &'a bir::BodyIrModule) {
        self.add_types(&module.nominal_declarations, &module.trait_implementations);
        for body in module.callable_declaration_frames() {
            let Some(callable) = &body.canonical else { continue };
            let frame = self.frames.entry(callable).or_insert_with(|| DeclaredFrame {
                first: body,
                last: body,
                trait_inputs: None,
                signature: OnceLock::new(),
                result: OnceLock::new(),
            });
            frame.last = body;
            let inputs = trait_values::published_inputs(body);
            if !inputs.is_empty() {
                frame.trait_inputs = Some(inputs);
            }
        }
    }

    /// Add nominal types and trait implementations in their declaration order.
    pub(super) fn add_types(
        &mut self,
        nominals: &'a [bir::NominalDeclaration],
        implementations: &'a [bir::TraitImplementation],
    ) {
        for declaration in nominals {
            self.nominal_order.push(declaration);
            self.nominals
                .entry(&declaration.canonical)
                .or_insert_with(|| DeclaredNominal {
                    first: declaration,
                    last: declaration,
                    constructor: OnceLock::new(),
                })
                .last = declaration;
        }
        for implementation in implementations {
            self.implementations
                .entry(&implementation.owner)
                .or_default()
                .entry(&implementation.method)
                .or_default()
                .push(implementation);
        }
    }

    /// The first declaration of a nominal type.
    pub(super) fn nominal(&self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        self.nominals.get(identity).map(|nominal| nominal.first)
    }

    /// The nominal types that one carrier key names, in declaration order. Any other name has none.
    pub(super) fn nominals_with_carrier(&self, key: &str) -> impl Iterator<Item = &'a bir::NominalDeclaration> {
        let positions = key.starts_with(NOMINAL_CARRIER_KEY_PREFIX).then(|| {
            let carriers = self.nominal_carriers.get_or_init(|| {
                let mut carriers = HashMap::<_, Vec<_>>::new();
                for (position, declaration) in self.nominal_order.iter().enumerate() {
                    if let Some(key) = bir::nominal_carrier_key(&declaration.canonical) {
                        carriers.entry(key).or_default().push(position);
                    }
                }
                carriers
            });
            carriers.get(key)
        });
        positions
            .flatten()
            .into_iter()
            .flatten()
            .map(|&position| self.nominal_order[position])
    }

    /// The implementations of one trait method for one owner, in declaration order.
    pub(super) fn implementations(
        &self,
        owner: &CanonicalSymbolId,
        method: &CanonicalSymbolId,
    ) -> &[&'a bir::TraitImplementation] {
        let methods = self.implementations.get(owner);
        methods
            .and_then(|methods| methods.get(method))
            .map_or(&[], Vec::as_slice)
    }
}

/// A module's view of its context: the unit's index of its loaded Loaves, then the source modules it can see.
#[derive(Default)]
pub(super) struct ContextDeclarations<'a> {
    loaded: Option<&'a DeclarationTable<'a>>,
    visible: DeclarationTable<'a>,
}

impl<'a> ContextDeclarations<'a> {
    /// Share the unit's index where the context has one, and index the modules that only this context holds.
    pub(super) fn select(context: ContextModules<'a>) -> Self {
        let mut visible = DeclarationTable::default();
        let loaded = context.dependency_facts().map(|facts| &facts.declarations);
        if loaded.is_some() {
            context.borrowed().iter().for_each(|module| visible.add_module(module));
        } else {
            context.iter().for_each(|module| visible.add_module(module));
        }
        Self { loaded, visible }
    }

    /// The tables in context order.
    pub(super) fn tables(&self) -> impl DoubleEndedIterator<Item = &DeclarationTable<'a>> {
        self.loaded.into_iter().chain([&self.visible])
    }

    /// The hidden trait inputs of a callable, from its last copy that has some.
    pub(super) fn trait_inputs(&self, callable: &CanonicalSymbolId) -> Option<&TraitInputs> {
        self.tables()
            .rev()
            .find_map(|table| table.frames.get(callable)?.trait_inputs.as_ref())
    }

    /// The declared result of a callable's first copy, for the refinement of opaque results.
    pub(super) fn signature(&self, callable: &CanonicalSymbolId) -> Option<&ReturnSignature> {
        let frame = self.tables().find_map(|table| table.frames.get(callable))?;
        Some(frame.signature.get_or_init(|| trait_returns::signature(frame.first)))
    }

    /// The result type of a callable's last copy, with the identities that interpret it.
    pub(super) fn result(&self, callable: &CanonicalSymbolId) -> Option<&ReturnCarrier> {
        let frame = self.tables().rev().find_map(|table| table.frames.get(callable))?;
        Some(frame.result.get_or_init(|| ReturnCarrier::of(frame.last)))
    }

    /// The field types of a nominal's last copy, with the identities that interpret them.
    pub(super) fn constructor(&self, nominal: &CanonicalSymbolId) -> Option<&ConstructorCarrier> {
        let nominal = self.tables().rev().find_map(|table| table.nominals.get(nominal))?;
        Some(nominal.constructor.get_or_init(|| ConstructorCarrier::of(nominal.last)))
    }
}
