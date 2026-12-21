//! Borrowed layout and declaration facts visible to a Body IR module seed.

use std::{
    borrow::{Borrow, Cow},
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::OnceLock,
};

use super::{ContextModules, bir, collect::PublishedNewtypeReturn};
use crate::typechecker::TypeCheckInfo;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};

/// The dependency roster for one unit, prepared only when a source seed needs it.
pub(super) struct DependencySeedIndex<'a> {
    modules: &'a [bir::BodyIrModule],
    facts: OnceLock<SeedFacts<'a>>,
}

impl<'a> DependencySeedIndex<'a> {
    /// Borrow the immutable dependencies for the lifetime of the lowering pass.
    pub(super) fn new(modules: &'a [bir::BodyIrModule]) -> Self {
        Self {
            modules,
            facts: OnceLock::new(),
        }
    }

    /// The loaded module roster; source modules are supplied separately by the component.
    pub(super) fn modules(&self) -> &'a [bir::BodyIrModule] {
        self.modules
    }

    /// Share the loaded declaration indexes across every source component and worker in this unit.
    pub(super) fn facts(&self) -> &SeedFacts<'a> {
        self.facts.get_or_init(|| {
            let mut facts = SeedFacts::index(self.modules);
            for module in self.modules {
                facts.declarations.add_module(module);
            }
            facts
        })
    }
}

/// One ordered layer of facts; the local nominal skeleton is owned because defaults are applied later.
pub(super) type Facts<'a, K, V> = HashMap<K, Cow<'a, V>>;

/// Precedence-ordered view over module facts. Equal keys are visible once, from the most recent layer.
#[derive(Clone, Copy)]
pub(super) struct LayeredFacts<'a, K, V: Clone> {
    layers: [Option<&'a Facts<'a, K, V>>; 3],
}

impl<K, V: Clone> Default for LayeredFacts<'_, K, V> {
    fn default() -> Self {
        Self { layers: [None; 3] }
    }
}

impl<'a, K: Eq + Hash, V: Clone> LayeredFacts<'a, K, V> {
    /// Select visible facts in descending precedence.
    pub(super) fn new(layers: [Option<&'a Facts<'a, K, V>>; 3]) -> Self {
        Self { layers }
    }

    /// Borrow the selected fact directly from its owning layer.
    pub(super) fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&'a V>
    where
        K: Borrow<Q>,
    {
        self.layers
            .iter()
            .copied()
            .flatten()
            .find_map(|layer| layer.get(key).map(Cow::as_ref))
    }

    /// Visit each visible key even if a lower-precedence layer contains it.
    pub(super) fn values(&self) -> impl Iterator<Item = &'a V> + '_ {
        self.layers
            .iter()
            .enumerate()
            .filter_map(|(index, layer)| layer.map(|map| (index, map)))
            .flat_map(move |(index, layer)| {
                layer.iter().filter_map(move |(key, value)| {
                    self.layers[..index]
                        .iter()
                        .flatten()
                        .all(|other| !other.contains_key(key))
                        .then(|| value.as_ref())
                })
            })
    }
}

/// One declaration inventory under the owner that keeps its module roster immutable.
#[derive(Default)]
pub(super) struct SeedFacts<'a> {
    pub(super) nominals: Facts<'a, String, bir::NominalDeclaration>,
    pub(super) fieldless_enums: Facts<'a, String, bir::FieldlessEnumDeclaration>,
    pub(super) value_enums: Facts<'a, String, bir::ValueEnumDeclaration>,
    pub(super) enums: Facts<'a, CanonicalSymbolId, bir::EnumDeclaration>,
    pub(super) constants: Facts<'a, CanonicalSymbolId, bir::Constant>,
    storage: HashMap<&'a CanonicalSymbolId, Option<&'a IncanType>>,
    callables: HashMap<&'a CanonicalSymbolId, CallableInput<'a>>,
    layouts: HashMap<&'a CanonicalSymbolId, Option<&'a bir::NominalDeclaration>>,
    methods: HashMap<&'a CanonicalSymbolId, Vec<MethodReturn<'a>>>,
    runtime_conflicts: bool,
    published_methods: HashMap<&'a CanonicalSymbolId, Vec<super::published_methods::BorrowedMethod<'a>>>,
    /// The declarations that settling a module's types reads by identity. Only the shared loaded roster fills it.
    pub(super) declarations: super::context_declarations::DeclarationTable<'a>,
}

impl<'a> SeedFacts<'a> {
    /// Borrow each declaration once, selecting its exact canonical key instead of its import spelling.
    fn index(modules: impl IntoIterator<Item = &'a bir::BodyIrModule>) -> Self {
        let mut facts = Self::default();
        for module in modules {
            facts.runtime_conflicts |= super::parameter_types::runtime_name_conflicts_for_module(module);
            super::published_methods::collect_module(module, &mut facts.published_methods);
            for declaration in &module.nominal_declarations {
                facts
                    .nominals
                    .insert(declaration.canonical.render_compact(), Cow::Borrowed(declaration));
                facts.keep_newtype_layout(module, declaration);
            }
            for declaration in &module.fieldless_enum_declarations {
                facts
                    .fieldless_enums
                    .insert(declaration.canonical.render_compact(), Cow::Borrowed(declaration));
            }
            for declaration in &module.value_enum_declarations {
                facts
                    .value_enums
                    .insert(declaration.canonical.render_compact(), Cow::Borrowed(declaration));
            }
            for declaration in &module.enum_declarations {
                facts
                    .enums
                    .insert(declaration.canonical.clone(), Cow::Borrowed(declaration));
            }
            for declaration in &module.constant_declarations {
                facts
                    .constants
                    .insert(declaration.canonical.clone(), Cow::Borrowed(&declaration.value));
            }
            for declaration in &module.static_declarations {
                keep_agreed(&mut facts.storage, &declaration.canonical, Some(&declaration.ty));
            }
            for body in module.callable_declaration_frames() {
                facts.keep_callable(body);
            }
        }
        facts
    }

    /// Index the exact declaring carrier before a call can borrow a retained newtype layout.
    fn keep_newtype_layout(&mut self, module: &bir::BodyIrModule, declaration: &'a bir::NominalDeclaration) {
        let owner = &declaration.canonical;
        if owner.kind != SemanticSourceTargetKind::Newtype {
            return;
        }
        let candidate = (declaration.public
            && declaration.type_parameters.is_empty()
            && declaration.native_item.is_empty()
            && declaration.fields == ["0"]
            && declaration.field_identities.len() == 1
            && declaration.field_identities.first() == Some(owner)
            && declaration.field_public == [true]
            && module.is_well_formed_nominal_declaration(declaration))
        .then_some(declaration);
        keep_agreed(&mut self.layouts, owner, candidate);
    }

    /// Retain the latest parameters and the latest closed return candidate under the exact callable identity.
    fn keep_callable(&mut self, body: &'a bir::Body) {
        let Some(identity) = &body.canonical else { return };
        let declaration = self.callables.entry(identity).or_default();
        declaration.parameters = &body.params;
        if body.type_parameters.is_empty()
            && !matches!(
                body.return_type,
                IncanType::Unknown | IncanType::Infer | IncanType::SelfType | IncanType::TypeVar(_)
            )
        {
            declaration.return_type = Some(&body.return_type);
        }
        if identity.kind == SemanticSourceTargetKind::Method
            && identity.namespace == incan_semantics_core::SymbolNamespace::Member
        {
            let owner = super::collect::declared_newtype_return_owner(body);
            self.methods.entry(identity).or_default().push(MethodReturn {
                owner,
                ty: &body.return_type,
            });
        }
    }

    /// Combine the shared loaded roster with the component's selected authored dependencies.
    pub(super) fn select(context: ContextModules<'a>) -> (Option<&'a Self>, Self) {
        if let Some(base) = context.dependency_facts() {
            return (Some(base), Self::index(context.borrowed().iter().copied()));
        }
        (None, Self::index(context))
    }
}

/// Keep one provider value when every copy agrees. A denial cannot be replaced by a later copy.
fn keep_agreed<'a, K: Eq + Hash, V: PartialEq>(
    facts: &mut HashMap<&'a K, Option<&'a V>>,
    key: &'a K,
    value: Option<&'a V>,
) {
    facts
        .entry(key)
        .and_modify(|previous| {
            if *previous != value {
                *previous = None;
            }
        })
        .or_insert(value);
}

/// Preserve the same agreement rule across the loaded and authored layers.
fn agreed<'a, V: PartialEq>(first: Option<Option<&'a V>>, second: Option<Option<&'a V>>) -> Option<Option<&'a V>> {
    match (first, second) {
        (Some(left), Some(right)) if left != right => Some(None),
        (left, right) => left.or(right),
    }
}

/// A declaration selected by identity, with the consumer's closed-return condition applied on demand.
#[derive(Clone, Copy, Default)]
pub(super) struct CallableInput<'a> {
    pub(super) parameters: &'a [bir::CallableParam],
    pub(super) return_type: Option<&'a IncanType>,
}

/// A borrowed checked method return candidate before exact owner-layout selection.
struct MethodReturn<'a> {
    owner: Option<&'a CanonicalSymbolId>,
    ty: &'a IncanType,
}

/// A module seed's borrow of the shared roster and its visible authored layer.
#[derive(Default)]
pub(super) struct SelectedDeclarations<'a> {
    base: Option<&'a SeedFacts<'a>>,
    authored: Option<&'a SeedFacts<'a>>,
    hooks: HashSet<&'a CanonicalSymbolId>,
}

impl<'a> SelectedDeclarations<'a> {
    /// Record only this consumer's selected newtype constructor hooks.
    pub(super) fn new(base: Option<&'a SeedFacts<'a>>, authored: &'a SeedFacts<'a>, info: &'a TypeCheckInfo) -> Self {
        let hooks = info
            .expressions
            .validated_newtype_coercions
            .values()
            .flat_map(|coercion| &coercion.steps)
            .filter_map(|step| step.ctor_identity.as_ref())
            .collect();
        Self {
            base,
            authored: Some(authored),
            hooks,
        }
    }

    /// The latest frame supplies parameters; the latest eligible closed frame supplies the result carrier.
    pub(super) fn callable(&self, identity: &CanonicalSymbolId) -> Option<CallableInput<'a>> {
        let base = self.base.and_then(|facts| facts.callables.get(identity)).copied();
        let authored = self.authored.and_then(|facts| facts.callables.get(identity)).copied();
        let latest = authored.or(base)?;
        let return_type = if identity.kind == SemanticSourceTargetKind::Function || self.hooks.contains(identity) {
            latest.return_type.or_else(|| base.and_then(|input| input.return_type))
        } else {
            None
        };
        Some(CallableInput {
            parameters: latest.parameters,
            return_type,
        })
    }

    /// An absent storage slot leaves inference in charge; a conflict denies the imported place.
    pub(super) fn storage(&self, identity: &CanonicalSymbolId) -> Option<Option<&'a IncanType>> {
        agreed(
            self.base.and_then(|facts| facts.storage.get(identity).copied()),
            self.authored.and_then(|facts| facts.storage.get(identity).copied()),
        )
    }

    /// Resolve method candidates at the checked call, including exact layout conflicts across both layers.
    pub(super) fn newtype_return(&self, method: &CanonicalSymbolId) -> Option<Option<PublishedNewtypeReturn<'a>>> {
        let candidates = [self.base, self.authored]
            .into_iter()
            .flatten()
            .filter_map(|facts| facts.methods.get(method))
            .flatten();
        let mut seen_owner = false;
        let mut selected = None;
        let mut denied = false;
        for candidate in candidates {
            let returned = candidate.owner.and_then(|owner| {
                seen_owner = true;
                let layout = agreed(
                    self.base.and_then(|facts| facts.layouts.get(owner).copied()),
                    self.authored.and_then(|facts| facts.layouts.get(owner).copied()),
                )
                .flatten()?;
                Some(PublishedNewtypeReturn {
                    ty: candidate.ty,
                    declaration: layout,
                })
            });
            match returned {
                Some(returned) if selected.as_ref().is_none_or(|prior| prior == &returned) => selected = Some(returned),
                _ => denied = true,
            }
        }
        seen_owner.then(|| if denied { None } else { selected })
    }

    /// Borrow only the provider methods indexed for the receiver's exact owner.
    pub(super) fn methods(
        &self,
        owner: &CanonicalSymbolId,
    ) -> impl Iterator<Item = &super::published_methods::BorrowedMethod<'a>> {
        [self.base, self.authored]
            .into_iter()
            .flatten()
            .filter_map(|facts| facts.published_methods.get(owner))
            .flatten()
    }

    /// Include names from only the admitted context layers.
    pub(super) fn runtime_name_conflicts(&self, name: &str) -> bool {
        [self.base, self.authored].into_iter().flatten().any(|facts| {
            facts.runtime_conflicts && name == incan_semantics_core::RuntimeBuiltinType::ValidationError.binding_name()
        })
    }
}
