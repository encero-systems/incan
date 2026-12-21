//! Checked borrowed storage classification under an exact lexical and nominal lookup environment.

use std::collections::{HashMap, HashSet};

use incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX;

use super::TypeChecker;
use super::type_answers::TypeQuestion;
use crate::nominal_inventory::InventoryRevision;
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::{ResolvedType, TypeInfo, split_module_qualified_nominal_name};
use crate::typechecker::split_canonical_public_library_type_name;

/// A type parameter name no source can write. It stands for a view type given as a type argument.
pub(super) const VIEW_ARGUMENT: &str = "<view>";

/// Mutation witnesses for the lookup routes read by storage classification. The source-owned nominal context and
/// lexical scope select source spellings, and the admitted dependency inventories select qualified layouts.
#[derive(PartialEq, Eq)]
struct BorrowLayoutInputs {
    scope: usize,
    symbols: InventoryRevision,
    source_module: InventoryRevision,
    dependency_members: InventoryRevision,
    dependency_paths: InventoryRevision,
    installed_loaves: InventoryRevision,
    compiled_layouts: InventoryRevision,
    compiled_traits: InventoryRevision,
    private_answers: InventoryRevision,
    private_layouts: InventoryRevision,
}

impl BorrowLayoutInputs {
    /// Capture constant-size exact witnesses before consulting any previously completed spelled type.
    fn capture(checker: &TypeChecker) -> Self {
        Self {
            scope: checker.symbols.current_scope_index(),
            symbols: checker.symbols.nominal_revision(),
            source_module: checker.borrow_layout_source_revision.clone(),
            dependency_members: checker.dependency_direct_member_symbols.revision(),
            dependency_paths: checker.dependency_module_path_segments.revision(),
            installed_loaves: checker.cached_pub_libraries.revision(),
            compiled_layouts: checker.transitive_pub_types.revision(),
            compiled_traits: checker.transitive_pub_traits.revision(),
            private_answers: checker.private_storage.dependencies.revision(),
            private_layouts: checker.private_storage.collected.revision(),
        }
    }
}

/// Completed answers for the current ownership lookup environment. A new environment drops all prior results, so
/// repeated lexical scopes and provider activations cannot retain an accumulating history.
#[derive(Default)]
pub(in crate::typechecker) struct BorrowLayoutCache {
    inputs: Option<BorrowLayoutInputs>,
    results: HashMap<(ResolvedType, bool), bool>,
}

impl BorrowLayoutCache {
    /// Release answers before accepting any query under a changed binding or layout revision.
    fn admit(&mut self, inputs: BorrowLayoutInputs) {
        if self.inputs.as_ref() != Some(&inputs) {
            self.inputs = Some(inputs);
            self.results.clear();
        }
    }
}

/// What the lookup of one nominal instantiation proves about its storage.
enum StoredMembers {
    /// Its values hold a borrow.
    Borrow,
    /// Its values hold a borrow when one of these types does.
    Types(Vec<ResolvedType>),
}

/// Return whether `name` can only spell one declaration; a type parameter or a builtin has no such spelling.
fn names_declaration(name: &str) -> bool {
    name.starts_with(NOMINAL_CARRIER_KEY_PREFIX)
        || split_canonical_public_library_type_name(name).is_some()
        || split_module_qualified_nominal_name(name).is_some()
}

impl TypeChecker {
    /// Return whether a value of `ty` stores an explicit or transitive borrow. Nominal declarations are the single
    /// source of their storage shape: generic arguments are substituted into fields, variant payloads or a newtype's
    /// underlying type before recursion, and declaration cycles do not manufacture a view.
    pub(in crate::typechecker) fn type_holds_borrow(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::HoldsBorrow, ty, || self.borrow_layout_query(ty, false))
    }

    /// Return whether the complete result is one user-defined nominal whose stored layout carries a borrow. Builtin
    /// carriers keep their recursive ownership modes; class, model, enum and newtype values own their aggregate
    /// storage even when one of its fields retains the declared source.
    pub(in crate::typechecker) fn direct_nominal_view_type(&self, ty: &ResolvedType) -> bool {
        self.answer_type(TypeQuestion::NominalView, ty, || self.nominal_stores_borrow(ty))
    }

    /// Classify a user-defined nominal by the fields it stores; any other type stores no nominal fields.
    fn nominal_stores_borrow(&self, ty: &ResolvedType) -> bool {
        let name = match ty {
            ResolvedType::Named(name) => name.as_str(),
            ResolvedType::Generic(name, _) if self.explicit_ownership_mode(name).is_none() => name.as_str(),
            _ => return false,
        };
        let declared = self.private_storage.declares(name)
            || matches!(
                self.stored_nominal_info(name),
                Some(TypeInfo::Class(_) | TypeInfo::Model(_) | TypeInfo::Enum(_) | TypeInfo::Newtype(_))
            );
        declared && self.borrow_layout_query(ty, true)
    }

    /// Classify one concrete type against the current program's immutable nominal storage graph.
    ///
    /// `nominal_only` excludes otherwise-unused generic arguments when the caller is asking specifically about the
    /// fields stored by a user-defined nominal. A false result reached through a declaration cycle is cached only when
    /// the complete top-level traversal found no borrow anywhere in the reachable graph.
    fn borrow_layout_query(&self, ty: &ResolvedType, nominal_only: bool) -> bool {
        let inputs = BorrowLayoutInputs::capture(self);
        let key = (ty.clone(), nominal_only);
        {
            let mut cache = self.view_type_cache.borrow_mut();
            cache.admit(inputs);
            if let Some(holds) = cache.results.get(&key).copied() {
                return holds;
            }
        }
        let mut visiting = HashSet::new();
        let mut completed = HashMap::new();
        let mut seen = HashSet::new();
        let (holds, _) = if nominal_only {
            match ty {
                ResolvedType::Named(name) => {
                    self.nominal_type_holds_borrow(ty, name, &[], &mut visiting, &mut completed, &mut seen)
                }
                ResolvedType::Generic(name, arguments) => {
                    self.nominal_type_holds_borrow(ty, name, arguments, &mut visiting, &mut completed, &mut seen)
                }
                _ => (false, true),
            }
        } else {
            self.type_holds_borrow_inner(ty, &mut visiting, &mut completed, &mut seen)
        };
        if !holds {
            completed.extend(seen.into_iter().map(|seen_key| (seen_key, false)));
        }
        self.view_type_cache.borrow_mut().results.extend(completed);
        holds
    }

    /// Traverse one checked storage shape while memoizing every complete concrete result.
    ///
    /// The boolean pair is `(holds_borrow, traversal_complete)`. Meeting an active nominal cycle returns an
    /// incomplete false result; any positive path is conclusive and therefore complete.
    fn type_holds_borrow_inner(
        &self,
        ty: &ResolvedType,
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let key = (ty.clone(), false);
        if let Some(holds) = completed
            .get(&key)
            .copied()
            .or_else(|| self.view_type_cache.borrow().results.get(&key).copied())
        {
            return (holds, true);
        }
        seen.insert(key.clone());
        let result = match ty {
            ResolvedType::Generic(name, arguments) if self.explicit_ownership_mode(name).is_some() => {
                let direct = matches!(
                    self.explicit_ownership_mode(name),
                    Some(
                        incan_lang::lang::types::ownership::OwnershipMode::Borrowed
                            | incan_lang::lang::types::ownership::OwnershipMode::BorrowedMut
                            | incan_lang::lang::types::ownership::OwnershipMode::Reference
                    )
                );
                if direct {
                    (true, true)
                } else {
                    self.any_type_holds_borrow(arguments, visiting, completed, seen)
                }
            }
            ResolvedType::Named(name) => self.nominal_type_holds_borrow(ty, name, &[], visiting, completed, seen),
            ResolvedType::Generic(name, arguments) => {
                let nominal = self.nominal_type_holds_borrow(ty, name, arguments, visiting, completed, seen);
                if nominal.0 {
                    nominal
                } else {
                    let nested = self.any_type_holds_borrow(arguments, visiting, completed, seen);
                    if nested.0 {
                        nested
                    } else {
                        (false, nominal.1 && nested.1)
                    }
                }
            }
            ResolvedType::Tuple(elements) => self.any_type_holds_borrow(elements, visiting, completed, seen),
            ResolvedType::Ref(_) | ResolvedType::RefMut(_) => (false, true),
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) | ResolvedType::TypeToken(inner) => {
                self.type_holds_borrow_inner(inner, visiting, completed, seen)
            }
            ResolvedType::FrozenDict(key, value) => {
                let children = [key.as_ref().clone(), value.as_ref().clone()];
                self.any_type_holds_borrow(&children, visiting, completed, seen)
            }
            ResolvedType::TypeVar(name) => (name == VIEW_ARGUMENT, true),
            // A stored Rust type holds no borrow: INCAN-T0120 refuses a member whose Rust type has lifetime parameters.
            ResolvedType::Function(_, _)
            | ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::SelfType
            | ResolvedType::Trait(_)
            | ResolvedType::RustPath(_)
            | ResolvedType::CallSiteInfer
            | ResolvedType::Unknown => (false, true),
        };
        if result.0 || result.1 {
            completed.insert(key, result.0);
        }
        result
    }

    /// Traverse concrete child types, preserving whether a false result encountered an active declaration cycle.
    fn any_type_holds_borrow(
        &self,
        types: &[ResolvedType],
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let mut complete = true;
        for ty in types {
            let result = self.type_holds_borrow_inner(ty, visiting, completed, seen);
            if result.0 {
                return (true, true);
            }
            complete &= result.1;
        }
        (false, complete)
    }

    /// The declaration that `name` selects, whether or not this module imports it: a signature of another module names
    /// its types by carrier key, by exporting Loaf or by declaring module.
    fn stored_nominal_info(&self, name: &str) -> Option<&TypeInfo> {
        self.lookup_semantic_type_info(name)
            .or_else(|| self.module_qualified_nominal_type_info(name))
    }

    /// Traverse the stored members of one concrete nominal instantiation with its declaration parameters substituted.
    fn nominal_type_holds_borrow(
        &self,
        concrete: &ResolvedType,
        name: &str,
        arguments: &[ResolvedType],
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let key = (concrete.clone(), true);
        if let Some(holds) = completed
            .get(&key)
            .copied()
            .or_else(|| self.view_type_cache.borrow().results.get(&key).copied())
        {
            return (holds, true);
        }
        seen.insert(key.clone());
        if !visiting.insert(concrete.clone()) {
            return (false, false);
        }
        let result = match self.stored_members(name, arguments) {
            StoredMembers::Borrow => (true, true),
            StoredMembers::Types(stored) => self.any_type_holds_borrow(&stored, visiting, completed, seen),
        };
        visiting.remove(concrete);
        if result.0 || result.1 {
            completed.insert(key, result.0);
        }
        result
    }

    /// The types that decide whether `name` with these type arguments holds a borrow. The declaring module's answer
    /// leaves only the arguments its values store. A declaration without one is read by its stored types.
    fn stored_members(&self, name: &str, arguments: &[ResolvedType]) -> StoredMembers {
        // While a dependency is collected its private names bind types without fields, so its collected layouts go
        // first.
        let private = self.private_storage.answer(name);
        let collected = self.private_storage.collected.get(name);
        let info = if private.is_some() || collected.is_some() {
            None
        } else {
            self.stored_nominal_info(name)
        };
        if let Some(answer) = private.or_else(|| info.and_then(TypeInfo::stored_borrows)) {
            if answer.holds {
                return StoredMembers::Borrow;
            }
            let stored = answer.arguments.iter();
            return StoredMembers::Types(
                stored
                    .filter_map(|index| arguments.get(usize::try_from(*index).ok()?).cloned())
                    .collect(),
            );
        }
        let parent;
        let (type_params, stored): (_, Vec<_>) = match info {
            Some(TypeInfo::Model(info)) => (
                &info.type_params,
                info.field_order
                    .iter()
                    .filter_map(|field| info.fields.get(field))
                    .map(|field| &field.ty)
                    .collect(),
            ),
            Some(TypeInfo::Class(info)) => {
                // An inherited field can name a type that only the parent's module resolves, so the parent answers too.
                parent = info.extends.clone().map(ResolvedType::Named);
                let fields = info.field_order.iter().filter_map(|field| info.fields.get(field));
                (
                    &info.type_params,
                    fields.map(|field| &field.ty).chain(&parent).collect(),
                )
            }
            Some(TypeInfo::Enum(info)) => (
                &info.type_params,
                info.variants
                    .iter()
                    .filter_map(|variant| info.variant_fields.get(variant))
                    .flatten()
                    .collect(),
            ),
            Some(TypeInfo::Newtype(info)) => (&info.type_params, vec![&info.underlying]),
            Some(TypeInfo::Builtin | TypeInfo::TypeAlias) => return StoredMembers::Types(Vec::new()),
            None => match collected {
                Some(layout) => (&layout.type_params, layout.stored.iter().collect()),
                // Installed trait declarations stand for a hidden adopter and have no storage layout of their own.
                // Their inventory proves the kind without hydrating a layout or selecting one repeated export route.
                None if self
                    .transitive_pub_traits
                    .get(name)
                    .is_some_and(|traits| !traits.is_empty()) =>
                {
                    return StoredMembers::Types(Vec::new());
                }
                // A spelling that names a declaration without giving its layout proves nothing about what it stores.
                None if names_declaration(name) => return StoredMembers::Borrow,
                None => return StoredMembers::Types(Vec::new()),
            },
        };
        let substitution = type_param_subst_map(type_params, arguments);
        StoredMembers::Types(
            stored
                .into_iter()
                .map(|ty| substitute_resolved_type(ty, &substitution))
                .collect(),
        )
    }
}
