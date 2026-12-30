//! What a nominal declaration stores, answered once by the module that declares it.
//!
//! A signature can name a type whose fields are private, or that is private itself, so the module that reads it often
//! can't resolve every stored type. Each module therefore settles its own declarations when their fields are collected.
//! The answer goes with the type into every interface and published record. The answers for private declarations go
//! into the module's interface under their carrier keys, because no reader imports them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use incan_semantics_core::body_ir::{NOMINAL_CARRIER_KEY_PREFIX, nominal_carrier_key};

use super::TypeChecker;
use crate::ast::{Declaration, Program, Spanned, TypeParam};
use crate::nominal_inventory::NominalInventory;
use crate::ownership_metadata::StoredBorrows;
use crate::symbols::{ResolvedType, ScopeKind, SymbolId, SymbolKind};
use crate::typechecker::collect::loaf_imports::import_aliases::ImportAliases;
use crate::typechecker::nominal_names::OutsideTypeParams;
use crate::typechecker::{declaration_name, is_public_decl, ownership_contracts::borrow_layouts::VIEW_ARGUMENT};

/// The stored types of one private declaration, collected from the source of a module that has no answer for it yet.
#[derive(Debug, Clone)]
pub(super) struct PrivateLayout {
    /// The dependency whose source declares it.
    module: String,
    /// The type parameters that its stored types name.
    pub(super) type_params: Vec<String>,
    /// The types of its fields, payloads or underlying value, and the class it extends.
    pub(super) stored: Vec<ResolvedType>,
}

/// What the private declarations of the checked module and its dependencies store.
#[derive(Default)]
pub(in crate::typechecker) struct PrivateStorage {
    /// The checked module's own answers, by carrier key.
    pub(in crate::typechecker) own: Arc<BTreeMap<String, StoredBorrows>>,
    /// Each dependency's answers by carrier key, under its module name.
    pub(in crate::typechecker) dependencies: NominalInventory<Arc<BTreeMap<String, StoredBorrows>>>,
    /// Declarations collected from dependency source, by carrier key, until every such dependency is collected.
    pub(super) collected: NominalInventory<PrivateLayout>,
}

impl PrivateStorage {
    /// Forget every dependency, for a check that selects its dependencies again.
    pub(in crate::typechecker) fn clear_dependencies(&mut self) {
        self.dependencies.clear();
        self.collected.clear();
    }

    /// Install the answers of one dependency. Most modules have none.
    pub(in crate::typechecker) fn install(&mut self, module: &str, answers: Arc<BTreeMap<String, StoredBorrows>>) {
        if !answers.is_empty() {
            self.dependencies.insert(module.to_string(), answers);
        }
    }

    /// Whether `name` is the carrier key of a private declaration of a dependency.
    pub(super) fn declares(&self, name: &str) -> bool {
        self.answer(name).is_some() || self.collected.contains_key(name)
    }

    /// The answer of the module that declares the private type `name`, a carrier key.
    pub(super) fn answer(&self, name: &str) -> Option<&StoredBorrows> {
        name.starts_with(NOMINAL_CARRIER_KEY_PREFIX)
            .then(|| self.dependencies.values().find_map(|answers| answers.get(name)))
            .flatten()
    }
}

/// The names that a visit of resolved types meets. No type changes.
#[derive(Default)]
struct RecordedNames(RefCell<Vec<String>>);

impl ImportAliases for RecordedNames {
    /// Record a name and keep it.
    fn replacement(&self, name: &str) -> Option<String> {
        self.0.borrow_mut().push(name.to_string());
        None
    }

    /// Every type is visited.
    fn is_empty(&self) -> bool {
        false
    }
}

/// The written parts of a nominal declaration that decide what its values store.
struct StoredTypes<'source> {
    type_params: &'source [TypeParam],
    members: Vec<&'source Spanned<crate::ast::Type>>,
    parent: Option<&'source str>,
}

/// Return the name and the stored types of a nominal declaration.
fn stored_types(declaration: &Declaration) -> Option<(&str, StoredTypes<'_>)> {
    let (name, type_params, members, parent) = match declaration {
        Declaration::Model(model) => (
            &model.name,
            &model.type_params,
            model.fields.iter().map(|field| &field.node.ty).collect(),
            None,
        ),
        Declaration::Class(class) => (
            &class.name,
            &class.type_params,
            class.fields.iter().map(|field| &field.node.ty).collect(),
            class.extends.as_deref(),
        ),
        Declaration::Enum(enumeration) => (
            &enumeration.name,
            &enumeration.type_params,
            enumeration
                .variants
                .iter()
                .flat_map(|variant| &variant.node.fields)
                .collect(),
            None,
        ),
        Declaration::Newtype(newtype) => (&newtype.name, &newtype.type_params, vec![&newtype.underlying], None),
        _ => return None,
    };
    Some((
        name,
        StoredTypes {
            type_params,
            members,
            parent,
        },
    ))
}

impl TypeChecker {
    /// Answer for each nominal declaration of the checked module what its values store. Call once its declarations are
    /// collected and before any body is checked.
    pub(in crate::typechecker) fn settle_stored_borrows(&mut self, declarations: &[Spanned<Declaration>]) {
        let mut settled = Vec::new();
        let mut own = BTreeMap::new();
        for declaration in declarations {
            let Some((name, stored)) = stored_types(&declaration.node) else {
                continue;
            };
            let Some(id) = self.symbols.lookup(name).filter(|id| {
                self.symbols
                    .get(*id)
                    .is_some_and(|symbol| symbol.span == declaration.span)
            }) else {
                continue;
            };
            let answer = self.stored_borrows_of(name, stored.type_params.len());
            if !is_public_decl(declaration)
                && let Some(key) = self.symbols.identity_of(id).and_then(nominal_carrier_key)
            {
                own.insert(key, answer.clone());
            }
            settled.push((id, answer));
        }
        self.private_storage.own = Arc::new(own);
        for (id, answer) in settled {
            self.set_stored_borrows(id, answer);
        }
    }

    /// Give the declaration that `id` binds the answer of its module.
    fn set_stored_borrows(&mut self, id: SymbolId, answer: StoredBorrows) {
        if let Some(symbol) = self.symbols.get_mut(id)
            && let SymbolKind::Type(info) = &mut symbol.kind
            && let Some(stored) = info.stored_borrows_mut()
        {
            *stored = Some(answer);
        }
    }

    /// Ask the stored types of `name` what its values hold: first with type arguments that hold nothing, then with a
    /// view type as each argument in turn.
    fn stored_borrows_of(&self, name: &str, type_params: usize) -> StoredBorrows {
        let holds = |view: Option<usize>| {
            let argument = |index| match view {
                Some(view) if view == index => ResolvedType::TypeVar(VIEW_ARGUMENT.to_string()),
                _ => ResolvedType::Unit,
            };
            self.direct_nominal_view_type(&match type_params {
                0 => ResolvedType::Named(name.to_string()),
                _ => ResolvedType::Generic(name.to_string(), (0..type_params).map(argument).collect()),
            })
        };
        if holds(None) {
            return StoredBorrows {
                holds: true,
                arguments: Vec::new(),
            };
        }
        StoredBorrows {
            holds: false,
            arguments: (0..type_params)
                .filter(|index| holds(Some(*index)))
                .filter_map(|index| u32::try_from(index).ok())
                .collect(),
        }
    }

    /// Give the private nominal declarations of a dependency their names while its public declarations are collected
    /// from source, so a public field or signature that names one keeps its identity.
    pub(in crate::typechecker) fn seed_private_nominal_names(&mut self, module_ast: &Program) {
        let start = self.symbols.all_symbols().len();
        for declaration in &module_ast.declarations {
            if !is_public_decl(declaration)
                && stored_types(&declaration.node).is_some()
                && let Some(shell) = Self::dependency_interface_shell(declaration)
            {
                self.symbols.define_import_binding_with_inferred_target(shell);
            }
        }
        self.symbols.withhold_dependency_interface_symbols(start);
    }

    /// Keep the stored types of the private declarations that a dependency's public declarations name, until each
    /// dependency in its import cycle is collected. Every other private name leaves the module's scope again. The
    /// module's own check reports what is wrong with a private declaration, so nothing is reported here.
    pub(in crate::typechecker) fn collect_private_layouts(&mut self, module_name: &str, module_ast: &Program) {
        let private = module_ast.declarations.iter().filter(|decl| !is_public_decl(decl));
        for declaration in private.clone() {
            if let Declaration::TypeAlias(alias) = &declaration.node {
                self.symbols.restore_current_scope_binding(&alias.name, None);
            }
        }
        let start = self.symbols.all_symbols().len();
        let reported = self.errors.len();
        let mut drafts = BTreeMap::new();
        for (name, written) in private.filter_map(|decl| stored_types(&decl.node)) {
            let Some(id) = self.symbols.lookup(name) else {
                continue;
            };
            let Some(key) = self.symbols.identity_of(id).and_then(nominal_carrier_key) else {
                continue;
            };
            let mut stored = self.with_signature_binders(ScopeKind::Block, written.type_params, |checker| {
                let members = written.members.iter();
                members
                    .map(|member| checker.resolve_stored_type_checked(member))
                    .collect::<Vec<_>>()
            });
            stored.extend(written.parent.map(|parent| ResolvedType::Named(parent.to_string())));
            let layout = PrivateLayout {
                module: module_name.to_string(),
                type_params: written.type_params.iter().map(|param| param.name.clone()).collect(),
                stored,
            };
            drafts.insert(name, (id, key, layout));
        }
        self.errors.truncate(reported);
        self.symbols.withhold_dependency_interface_symbols(start);
        if drafts.is_empty() {
            return;
        }
        let carrier_names = drafts
            .iter()
            .map(|(name, (_, key, _))| (key.as_str(), *name))
            .collect::<HashMap<_, _>>();
        let named = self.named_private_types(module_ast, |name| {
            let spelling = carrier_names.get(name).copied().unwrap_or(name);
            let (name, (_, _, layout)) = drafts.get_key_value(spelling)?;
            Some((*name, layout.stored.as_slice()))
        });
        for name in drafts.keys().filter(|name| !named.contains(**name)) {
            self.symbols.restore_current_scope_binding(name, None);
        }
        drafts.retain(|name, _| named.contains(*name));

        let scope = self.module_nominal_scope();
        let mut declared = Vec::with_capacity(drafts.len());
        for (id, key, mut layout) in drafts.into_values() {
            let names = OutsideTypeParams {
                scope: &scope,
                type_params: &layout.type_params,
            };
            for ty in &mut layout.stored {
                Self::remap_resolved_type_with_import_aliases(ty, &names);
            }
            declared.push((id, key.clone(), layout.type_params.len()));
            self.private_storage.collected.insert(key, layout);
        }
        // This module's ownership headers name these types as its source does.
        for (id, key, type_params) in declared {
            let answer = self.stored_borrows_of(&key, type_params);
            self.set_stored_borrows(id, answer);
        }
    }

    /// The private declarations reachable from the module's public surface, each visited once. `stored` resolves a
    /// source spelling or a canonical carrier key to the same declaration name and borrowed layout. Native generic
    /// arguments already carry canonical identities during collection; losing those layouts would manufacture views
    /// before the component's complete storage graph can settle.
    fn named_private_types<'layout>(
        &self,
        module_ast: &Program,
        stored: impl Fn(&str) -> Option<(&'layout str, &'layout [ResolvedType])>,
    ) -> HashSet<String> {
        let names = RecordedNames::default();
        for name in module_ast
            .declarations
            .iter()
            .filter(|decl| is_public_decl(decl))
            .filter_map(declaration_name)
        {
            if let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get(id)) {
                self.remap_symbol_kind_with_import_aliases(&mut symbol.kind.clone(), &names);
            }
            if let Some(alias) = self.type_aliases.get(name) {
                Self::remap_resolved_type_with_import_aliases(&mut alias.target.clone(), &names);
            }
        }
        let mut named = HashSet::new();
        loop {
            let Some(name) = names.0.borrow_mut().pop() else {
                return named;
            };
            let Some((declaration, types)) = stored(&name) else {
                continue;
            };
            if !named.insert(declaration.to_string()) {
                continue;
            }
            for ty in types {
                Self::remap_resolved_type_with_import_aliases(&mut ty.clone(), &names);
            }
        }
    }

    /// Answer for the private declarations collected from source, now that every module they can name is collected.
    pub(in crate::typechecker) fn settle_collected_private_layouts(&mut self) {
        let mut answers: BTreeMap<String, BTreeMap<String, StoredBorrows>> = BTreeMap::new();
        for (key, layout) in self.private_storage.collected.iter() {
            let answer = self.stored_borrows_of(key, layout.type_params.len());
            answers
                .entry(layout.module.clone())
                .or_default()
                .insert(key.clone(), answer);
        }
        self.private_storage.collected.clear();
        for (module, answers) in answers {
            self.private_storage.install(&module, Arc::new(answers));
        }
    }
}
