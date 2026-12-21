//! The declarations of the modules around one module, found by checked identity.
//!
//! Lowering a module reads the layouts, signatures and constants of the few declarations that its bodies name. A
//! lowering pass indexes each module once and shares that index among all modules that can see it: the loaded Loaves in
//! one [`DeclarationIndex`], the source modules in another that grows as they are lowered. [`ContextIndex`] is one
//! module's view of them.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::nominal_carriers::{ConstructorCarrier, ReturnCarrier};
use super::published_methods::{self, BorrowedMethod};
use super::trait_returns::{self, ReturnSignature};
use super::trait_values::{self, TraitInputs};
use super::{CanonicalSymbolId, IncanType, bir};
use incan_semantics_core::SemanticSourceTargetKind;

/// The copies of one declaration, each with the position of its module, in module order.
///
/// Most declarations have one copy. A module also carries the foreign declarations that its calls select.
pub(super) struct Copies<T> {
    first: (usize, T),
    later: Vec<(usize, T)>,
}

impl<T> Copies<T> {
    /// Keep the copy of one more module.
    fn insert(&mut self, module: usize, value: T) {
        let after = self.later.partition_point(|(position, _)| *position <= module);
        if after == 0 && module < self.first.0 {
            let first = std::mem::replace(&mut self.first, (module, value));
            self.later.insert(0, first);
        } else {
            self.later.insert(after, (module, value));
        }
    }

    /// The copies in the modules that a reader sees, in module order.
    fn read_by(&self, reads: Reads<'_>) -> impl DoubleEndedIterator<Item = &T> {
        std::iter::once(&self.first)
            .chain(&self.later)
            .filter_map(move |(module, value)| reads.sees(*module).then_some(value))
    }
}

/// Facts by the identity of the declaration they belong to.
pub(super) type Declared<'a, T> = HashMap<&'a CanonicalSymbolId, Copies<T>>;

/// Add one module's copy of a declaration.
fn declare<'a, T>(table: &mut Declared<'a, T>, identity: &'a CanonicalSymbolId, module: usize, value: T) {
    match table.entry(identity) {
        std::collections::hash_map::Entry::Occupied(mut copies) => copies.get_mut().insert(module, value),
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(Copies {
                first: (module, value),
                later: Vec::new(),
            });
        }
    }
}

/// Which modules of an index one reader sees.
#[derive(Clone, Copy)]
pub(super) enum Reads<'a> {
    /// Every module.
    All,
    /// The modules at these ascending positions.
    Listed(&'a [usize]),
    /// The modules that follow a position.
    After(usize),
}

impl Reads<'_> {
    /// Whether the reader sees the module at `position`.
    pub(super) fn sees(self, position: usize) -> bool {
        match self {
            Self::All => true,
            Self::Listed(positions) => positions.binary_search(&position).is_ok(),
            Self::After(reader) => position > reader,
        }
    }
}

/// One nominal type, with the field types that a construction of it reads.
pub(super) struct DeclaredNominal<'a> {
    declaration: &'a bir::NominalDeclaration,
    constructor: OnceLock<Box<ConstructorCarrier>>,
}

/// One callable frame, with the facts that settling a caller's types derives from it at the first read.
pub(super) struct DeclaredFrame<'a> {
    body: &'a bir::Body,
    trait_inputs: OnceLock<Box<TraitInputs>>,
    signature: OnceLock<Box<ReturnSignature>>,
    result: OnceLock<Box<ReturnCarrier>>,
}

/// Every declaration of a group of modules, indexed once.
#[derive(Default)]
pub(super) struct DeclarationIndex<'a> {
    modules: Vec<(usize, &'a bir::BodyIrModule)>,
    nominals: Declared<'a, DeclaredNominal<'a>>,
    enums: Declared<'a, &'a bir::EnumDeclaration>,
    fieldless_enums: Declared<'a, &'a bir::FieldlessEnumDeclaration>,
    value_enums: Declared<'a, &'a bir::ValueEnumDeclaration>,
    constants: Declared<'a, &'a bir::Constant>,
    /// The storage types of statics.
    storage: Declared<'a, &'a IncanType>,
    frames: Declared<'a, DeclaredFrame<'a>>,
    /// The nominal types that have a field, by the field's identity.
    field_owners: Declared<'a, &'a bir::NominalDeclaration>,
    /// The enums that have a variant, by the variant's identity.
    variant_owners: Declared<'a, &'a bir::EnumDeclaration>,
    fieldless_variant_owners: Declared<'a, &'a bir::FieldlessEnumDeclaration>,
    /// The layouts of newtypes. A copy that a caller cannot read is `None`.
    newtype_layouts: Declared<'a, Option<&'a bir::NominalDeclaration>>,
    /// Immutable methods that take only their receiver, by their owner.
    receiver_methods: HashMap<&'a CanonicalSymbolId, Vec<(usize, BorrowedMethod<'a>)>>,
    /// Trait implementations by their owner, then by the trait's method.
    implementations:
        HashMap<&'a CanonicalSymbolId, HashMap<&'a CanonicalSymbolId, Vec<(usize, &'a bir::TraitImplementation)>>>,
    /// Nominal types by their carrier key.
    carriers: HashMap<String, Vec<(usize, &'a bir::NominalDeclaration)>>,
    /// Nominal types that the runtime provides, by their declared name.
    native_nominals: HashMap<&'a str, Vec<(usize, &'a bir::NominalDeclaration)>>,
    /// The private bodies that a class passes on to its descendants.
    inherited_bodies: Vec<(usize, &'a bir::Body)>,
    /// The modules that declare a type with the name of a runtime type.
    runtime_name_conflicts: Vec<usize>,
}

impl<'a> DeclarationIndex<'a> {
    /// Index modules at their positions in the iteration.
    pub(super) fn of(modules: impl IntoIterator<Item = &'a bir::BodyIrModule>) -> Self {
        let mut index = Self::default();
        for (position, module) in modules.into_iter().enumerate() {
            index.add_module(position, module);
        }
        index
    }

    /// Add the declarations of the module at `position`.
    pub(super) fn add_module(&mut self, position: usize, module: &'a bir::BodyIrModule) {
        self.modules.push((position, module));
        self.add_nominals(position, &module.nominal_declarations);
        self.add_enums(
            position,
            &module.enum_declarations,
            &module.fieldless_enum_declarations,
            &module.value_enum_declarations,
        );
        self.add_constants(position, &module.constant_declarations);
        self.add_implementations(position, &module.trait_implementations);
        for declaration in &module.nominal_declarations {
            if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
                let layout = readable_newtype(module, declaration).then_some(declaration);
                declare(&mut self.newtype_layouts, &declaration.canonical, position, layout);
            }
        }
        for declaration in &module.static_declarations {
            declare(&mut self.storage, &declaration.canonical, position, &declaration.ty);
        }
        for body in module.callable_declaration_frames() {
            if let Some(callable) = &body.canonical {
                let frame = DeclaredFrame {
                    body,
                    trait_inputs: OnceLock::new(),
                    signature: OnceLock::new(),
                    result: OnceLock::new(),
                };
                declare(&mut self.frames, callable, position, frame);
            }
        }
        published_methods::collect_module(module, |owner, method| {
            self.receiver_methods.entry(owner).or_default().push((position, method));
        });
        self.inherited_bodies.extend(
            module
                .inherited_receiver_bodies
                .iter()
                .map(|body| (position, body.as_ref())),
        );
        if super::parameter_types::runtime_name_conflicts_for_module(module) {
            self.runtime_name_conflicts.push(position);
        }
    }

    /// Add nominal types with their fields.
    pub(super) fn add_nominals(&mut self, position: usize, nominals: &'a [bir::NominalDeclaration]) {
        for declaration in nominals {
            let nominal = DeclaredNominal {
                declaration,
                constructor: OnceLock::new(),
            };
            declare(&mut self.nominals, &declaration.canonical, position, nominal);
            for field in &declaration.field_identities {
                declare(&mut self.field_owners, field, position, declaration);
            }
            if let Some(key) = bir::nominal_carrier_key(&declaration.canonical) {
                self.carriers.entry(key).or_default().push((position, declaration));
            }
            if !declaration.native_item.is_empty()
                && bir::native_nominal_item(&declaration.canonical).as_deref() == Some(declaration.native_item.as_str())
            {
                let named = self.native_nominals.entry(&declaration.name).or_default();
                named.push((position, declaration));
            }
        }
    }

    /// Add enums with their variants.
    pub(super) fn add_enums(
        &mut self,
        position: usize,
        enums: &'a [bir::EnumDeclaration],
        fieldless: &'a [bir::FieldlessEnumDeclaration],
        values: &'a [bir::ValueEnumDeclaration],
    ) {
        for declaration in enums {
            declare(&mut self.enums, &declaration.canonical, position, declaration);
            for variant in &declaration.variants {
                declare(&mut self.variant_owners, &variant.canonical, position, declaration);
            }
        }
        for declaration in fieldless {
            declare(&mut self.fieldless_enums, &declaration.canonical, position, declaration);
            for variant in &declaration.variants {
                let owners = &mut self.fieldless_variant_owners;
                declare(owners, &variant.canonical, position, declaration);
            }
        }
        for declaration in values {
            declare(&mut self.value_enums, &declaration.canonical, position, declaration);
        }
    }

    /// Add immutable values.
    pub(super) fn add_constants(
        &mut self,
        position: usize,
        constants: impl IntoIterator<Item = &'a bir::ConstantDeclaration>,
    ) {
        for declaration in constants {
            declare(
                &mut self.constants,
                &declaration.canonical,
                position,
                &declaration.value,
            );
        }
    }

    /// Add trait implementations in their declaration order.
    pub(super) fn add_implementations(&mut self, position: usize, implementations: &'a [bir::TraitImplementation]) {
        for implementation in implementations {
            self.implementations
                .entry(&implementation.owner)
                .or_default()
                .entry(&implementation.method)
                .or_default()
                .push((position, implementation));
        }
    }
}

/// Whether a call can borrow the layout of a newtype from the module that declares it.
fn readable_newtype(module: &bir::BodyIrModule, declaration: &bir::NominalDeclaration) -> bool {
    declaration.public
        && declaration.type_parameters.is_empty()
        && declaration.native_item.is_empty()
        && declaration.fields == ["0"]
        && declaration.field_identities.len() == 1
        && declaration.field_identities.first() == Some(&declaration.canonical)
        && declaration.field_public == [true]
        && module.is_well_formed_nominal_declaration(declaration)
}

/// The declarations that one module reads, in context order: loaded Loaves, imported source modules, the completed
/// members of its import cycle and the declarations of the members that follow it.
#[derive(Clone, Copy, Default)]
pub(super) struct ContextIndex<'a> {
    layers: [Option<(&'a DeclarationIndex<'a>, Reads<'a>)>; 4],
}

impl<'a> ContextIndex<'a> {
    /// Read the layers in context order.
    pub(super) fn new(layers: [Option<(&'a DeclarationIndex<'a>, Reads<'a>)>; 4]) -> Self {
        Self { layers }
    }

    /// Read every module of one index.
    pub(super) fn all(index: &'a DeclarationIndex<'a>) -> Self {
        Self::new([Some((index, Reads::All)), None, None, None])
    }

    /// The indexes with what this module sees of each.
    fn layers(self) -> impl DoubleEndedIterator<Item = (&'a DeclarationIndex<'a>, Reads<'a>)> {
        self.layers.into_iter().flatten()
    }

    /// The modules that this module reads, in context order.
    pub(super) fn modules(self) -> impl Iterator<Item = &'a bir::BodyIrModule> {
        self.layers().flat_map(|(index, reads)| {
            let modules = index.modules.iter();
            modules.filter_map(move |&(position, module)| reads.sees(position).then_some(module))
        })
    }

    /// The copies of a declaration that this module sees, in context order.
    fn copies<T: 'a>(
        self,
        table: impl Fn(&'a DeclarationIndex<'a>) -> &'a Declared<'a, T>,
        identity: &CanonicalSymbolId,
    ) -> impl DoubleEndedIterator<Item = &'a T> {
        self.layers()
            .filter_map(move |(index, reads)| Some(table(index).get(identity)?.read_by(reads)))
            .flatten()
    }

    /// The entries of a table with several entries for one key, in context order.
    fn entries<T: Copy + 'a>(
        self,
        find: impl Fn(&'a DeclarationIndex<'a>) -> Option<&'a Vec<(usize, T)>>,
    ) -> impl Iterator<Item = T> {
        self.layers().flat_map(move |(index, reads)| {
            let entries = find(index).into_iter().flatten();
            entries.filter_map(move |&(module, entry)| reads.sees(module).then_some(entry))
        })
    }

    /// The first copy of a nominal type.
    pub(super) fn first_nominal(self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        let mut copies = self.copies(|index| &index.nominals, identity);
        copies.next().map(|nominal| nominal.declaration)
    }

    /// The last copy of a nominal type.
    pub(super) fn nominal(self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        let mut copies = self.copies(|index| &index.nominals, identity);
        copies.next_back().map(|nominal| nominal.declaration)
    }

    /// The field types of a nominal type's last copy, with the identities that interpret them.
    pub(super) fn constructor(self, nominal: &CanonicalSymbolId) -> Option<&'a ConstructorCarrier> {
        let nominal = self.copies(|index| &index.nominals, nominal).next_back()?;
        let read = || Box::new(ConstructorCarrier::of(nominal.declaration));
        Some(nominal.constructor.get_or_init(read))
    }

    /// The last copy of an enum with its payloads.
    pub(super) fn enumeration(self, identity: &CanonicalSymbolId) -> Option<&'a bir::EnumDeclaration> {
        self.copies(|index| &index.enums, identity).next_back().copied()
    }

    /// The last copy of an enum whose variants have no fields.
    pub(super) fn fieldless_enum(self, identity: &CanonicalSymbolId) -> Option<&'a bir::FieldlessEnumDeclaration> {
        self.copies(|index| &index.fieldless_enums, identity)
            .next_back()
            .copied()
    }

    /// The last copy of an enum whose variants have a scalar value.
    pub(super) fn value_enum(self, identity: &CanonicalSymbolId) -> Option<&'a bir::ValueEnumDeclaration> {
        self.copies(|index| &index.value_enums, identity).next_back().copied()
    }

    /// The last copy of an immutable value.
    pub(super) fn constant(self, identity: &CanonicalSymbolId) -> Option<&'a bir::Constant> {
        self.copies(|index| &index.constants, identity).next_back().copied()
    }

    /// The nominal types that have a field, the last first.
    pub(super) fn field_owners(self, field: &CanonicalSymbolId) -> impl Iterator<Item = &'a bir::NominalDeclaration> {
        self.copies(|index| &index.field_owners, field).rev().copied()
    }

    /// The last copy of the enum that has a variant.
    pub(super) fn variant_owner(self, variant: &CanonicalSymbolId) -> Option<&'a bir::EnumDeclaration> {
        self.copies(|index| &index.variant_owners, variant).next_back().copied()
    }

    /// The last copy of the enum without payloads that has a variant.
    pub(super) fn fieldless_variant_owner(
        self,
        variant: &CanonicalSymbolId,
    ) -> Option<&'a bir::FieldlessEnumDeclaration> {
        self.copies(|index| &index.fieldless_variant_owners, variant)
            .next_back()
            .copied()
    }

    /// The storage type of a static: `None` without a declaration, `Some(None)` when its copies disagree.
    pub(super) fn storage(self, identity: &CanonicalSymbolId) -> Option<Option<&'a IncanType>> {
        let mut copies = self.copies(|index| &index.storage, identity).copied();
        let first = copies.next()?;
        Some(copies.all(|copy| copy == first).then_some(first))
    }

    /// The layout of a newtype that every copy declares readable and alike.
    pub(super) fn newtype_layout(self, identity: &CanonicalSymbolId) -> Option<&'a bir::NominalDeclaration> {
        let mut copies = self.copies(|index| &index.newtype_layouts, identity).copied();
        let first = copies.next()??;
        copies.all(|copy| copy == Some(first)).then_some(first)
    }

    /// The frames of a callable, in context order.
    pub(super) fn frames(self, callable: &CanonicalSymbolId) -> impl DoubleEndedIterator<Item = &'a bir::Body> {
        self.copies(|index| &index.frames, callable).map(|frame| frame.body)
    }

    /// The hidden trait inputs of a callable, from its last frame that has some.
    pub(super) fn trait_inputs(self, callable: &CanonicalSymbolId) -> Option<&'a TraitInputs> {
        self.copies(|index| &index.frames, callable)
            .rev()
            .map(|frame| {
                let read = || Box::new(trait_values::published_inputs(frame.body));
                frame.trait_inputs.get_or_init(read).as_ref()
            })
            .find(|inputs| !inputs.is_empty())
    }

    /// The declared result of a callable's first frame, for the refinement of opaque results.
    pub(super) fn signature(self, callable: &CanonicalSymbolId) -> Option<&'a ReturnSignature> {
        let frame = self.copies(|index| &index.frames, callable).next()?;
        let read = || Box::new(trait_returns::signature(frame.body));
        Some(frame.signature.get_or_init(read))
    }

    /// The result type of a callable's last frame, with the identities that interpret it.
    pub(super) fn result(self, callable: &CanonicalSymbolId) -> Option<&'a ReturnCarrier> {
        let frame = self.copies(|index| &index.frames, callable).next_back()?;
        Some(frame.result.get_or_init(|| Box::new(ReturnCarrier::of(frame.body))))
    }

    /// The immutable methods of an owner that take only their receiver.
    pub(super) fn receiver_methods(self, owner: &CanonicalSymbolId) -> impl Iterator<Item = BorrowedMethod<'a>> {
        self.entries(|index| index.receiver_methods.get(owner))
    }

    /// The implementations of one trait method for one owner, in declaration order.
    pub(super) fn implementations(
        self,
        owner: &CanonicalSymbolId,
        method: &CanonicalSymbolId,
    ) -> impl Iterator<Item = &'a bir::TraitImplementation> {
        self.entries(|index| index.implementations.get(owner)?.get(method))
    }

    /// The nominal types that a carrier key names. Any other name has none.
    pub(super) fn nominals_with_carrier(self, key: &str) -> impl Iterator<Item = &'a bir::NominalDeclaration> {
        self.entries(|index| index.carriers.get(key))
    }

    /// The nominal types with a declared name that the runtime provides.
    pub(super) fn native_nominals(self, name: &str) -> impl Iterator<Item = &'a bir::NominalDeclaration> {
        self.entries(|index| index.native_nominals.get(name))
    }

    /// The private bodies that classes pass on to their descendants.
    pub(super) fn inherited_bodies(self) -> impl Iterator<Item = &'a bir::Body> {
        self.entries(|index| Some(&index.inherited_bodies))
    }

    /// Whether a module declares a type with the name of a runtime type.
    pub(super) fn conflicts_with_runtime_name(self) -> bool {
        self.layers()
            .any(|(index, reads)| index.runtime_name_conflicts.iter().any(|&module| reads.sees(module)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Copies, Reads};

    /// Modules finish in any order, and each reader sees the copies of its own modules in module order.
    #[test]
    fn copies_keep_module_order_for_each_reader() {
        let mut copies = Copies {
            first: (5, "five"),
            later: Vec::new(),
        };
        copies.insert(9, "nine");
        copies.insert(2, "two");
        copies.insert(5, "five again");
        let read = |reads| copies.read_by(reads).copied().collect::<Vec<_>>();
        assert_eq!(read(Reads::All), ["two", "five", "five again", "nine"]);
        assert_eq!(read(Reads::Listed(&[2, 9])), ["two", "nine"]);
        assert_eq!(read(Reads::After(5)), ["nine"]);
        assert!(read(Reads::Listed(&[])).is_empty());
    }
}
