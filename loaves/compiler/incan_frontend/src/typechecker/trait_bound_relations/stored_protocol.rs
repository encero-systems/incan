//! Locate the checked stored field that prevents traversal or reconstruction.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use crate::ast::Span;
use crate::diagnostics::CompileError;
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::{ResolvedType, TypeBoundInfo, TypeInfo};
use crate::typechecker::TypeChecker;
use crate::typechecker::helpers::collection_type_id;
use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::{
    PRIMITIVE_REFLECTION_MODULE, RECONSTRUCT_TRAIT, STDLIB_PRIMITIVES_LOAF, STDLIB_ROOT, WALK_TRAIT,
};
use incan_lang::lang::types::{collections::CollectionTypeId, numerics};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

impl TypeChecker {
    /// Explain an unsatisfied bound only for the primitive reflection Loaf's checked trait identity.
    pub(in crate::typechecker) fn explain_stored_protocol_bound(
        &self,
        error: CompileError,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
    ) -> CompileError {
        let Some(target) = self.type_bound_identity(bound) else {
            return error;
        };
        let (origin, name) = self.bound_trait_declaration_key(target);
        if !matches!(name.as_str(), WALK_TRAIT | RECONSTRUCT_TRAIT)
            || !matches!(origin, SymbolOrigin::Package { library, module_path }
                if library == STDLIB_PRIMITIVES_LOAF && module_path.as_slice() == PRIMITIVE_REFLECTION_MODULE)
        {
            return error;
        }
        match self.stored_protocol_failure(ty, bound) {
            Some(failure) => failure.explain(error, &name),
            None => error,
        }
    }

    /// Refuse a missing stored-value hook with the field that prevents the type from providing it.
    /// Only call this after normal method resolution, so an authored hook always has priority.
    pub(in crate::typechecker) fn stored_protocol_member_refusal(
        &self,
        ty: &ResolvedType,
        method: &str,
        span: Span,
    ) -> Option<CompileError> {
        let name = match magic_methods::from_str(method)? {
            MagicMethodId::Walk | MagicMethodId::Shape => WALK_TRAIT,
            MagicMethodId::Reconstruct => RECONSTRUCT_TRAIT,
            _ => return None,
        };
        let bound = TypeBoundInfo {
            name: name.into(),
            source_name: Some(name.into()),
            type_args: Vec::new(),
            module_path: Some(
                std::iter::once(STDLIB_ROOT)
                    .chain(PRIMITIVE_REFLECTION_MODULE.iter().copied())
                    .map(str::to_owned)
                    .collect(),
            ),
            implementation_type_params: Vec::new(),
            inferred: false,
        };
        let failure = self.stored_protocol_failure(ty, &bound)?;
        let error = CompileError::type_error(
            format!("Cannot call '{method}' through the stored-value contract"),
            span,
        );
        Some(failure.explain(error, name))
    }

    /// Find a field path only when the missing capability belongs to nested stored data.
    /// Direct unsupported types and other refusals keep the ordinary checked call diagnostic.
    fn stored_protocol_failure(&self, ty: &ResolvedType, bound: &TypeBoundInfo) -> Option<StoredProtocolFailure> {
        let mut visit = StoredProtocolVisit {
            checker: self,
            bound,
            path: self.diagnostic_type(ty),
            active: HashSet::new(),
            declaration: None,
        };
        visit
            .visit_type(ty)
            .err()
            .filter(|failure| failure.declaration.is_some())
    }
}

/// One path to a field whose typed value cannot traverse the selected protocol.
struct StoredProtocolFailure {
    path: String,
    ty: String,
    declaration: Option<CanonicalSymbolId>,
    authored_trait_possible: bool,
}

impl StoredProtocolFailure {
    /// Attach the complete path and the declaration of its innermost known stored slot.
    fn explain(self, error: CompileError, trait_name: &str) -> CompileError {
        let mut error = error.with_note(format!(
            "Stored field '{}' has type '{}', which does not provide '{trait_name}'",
            self.path, self.ty,
        ));
        if let Some(declaration) = self.declaration {
            error = error.with_related_declaration(declaration, "Stored field is declared here");
        }
        if self.authored_trait_possible {
            error = error.with_hint(format!(
                "The author of '{}' can supply the '{trait_name}' members",
                self.ty,
            ));
        }
        error
    }
}

/// Traverse checked nominal and container types, keeping just the active path and its nearest field declaration.
struct StoredProtocolVisit<'checker> {
    checker: &'checker TypeChecker,
    bound: &'checker TypeBoundInfo,
    path: String,
    active: HashSet<String>,
    declaration: Option<&'checker CanonicalSymbolId>,
}

impl<'checker> StoredProtocolVisit<'checker> {
    /// Follow the actual declared element types while leaving open and erroneous types to ordinary bound checking.
    fn visit_type(&mut self, ty: &ResolvedType) -> Result<(), StoredProtocolFailure> {
        match ty {
            ResolvedType::Named(name) => self.visit_nominal(ty, name, &[]),
            ResolvedType::Generic(name, _) if numerics::decimal_constructor_from_str(name).is_some() => Ok(()),
            ResolvedType::Generic(_, args) if ty.is_union() => self.visit_elements(args, ""),
            ResolvedType::Generic(name, args) => match collection_type_id(name) {
                Some(CollectionTypeId::Option) => self.visit_elements(args, ""),
                Some(
                    CollectionTypeId::List
                    | CollectionTypeId::Set
                    | CollectionTypeId::FrozenList
                    | CollectionTypeId::FrozenSet,
                ) => self.visit_elements(args, "[]"),
                Some(CollectionTypeId::Dict | CollectionTypeId::FrozenDict) => self.visit_elements(args, "[]"),
                Some(CollectionTypeId::Tuple | CollectionTypeId::Result) => self.visit_elements(args, ""),
                Some(CollectionTypeId::Generator) => Err(self.failure(ty, false)),
                None => self.visit_nominal(ty, name, args),
            },
            ResolvedType::Tuple(items) => self.visit_elements(items, ""),
            ResolvedType::FrozenList(element) | ResolvedType::FrozenSet(element) => self.visit_element("[]", element),
            ResolvedType::FrozenDict(key, value) => {
                self.visit_element("[].key", key)?;
                self.visit_element("[].value", value)
            }
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.visit_type(inner),
            ResolvedType::RustPath(_)
            | ResolvedType::Function(..)
            | ResolvedType::TypeToken(_)
            | ResolvedType::Trait(_) => Err(self.failure(ty, false)),
            _ => Ok(()),
        }
    }

    /// Select the authored trait first, then inspect models, enums and source newtypes by their checked declaration.
    fn visit_nominal(
        &mut self,
        ty: &ResolvedType,
        name: &str,
        args: &[ResolvedType],
    ) -> Result<(), StoredProtocolFailure> {
        if self
            .checker
            .type_satisfies_explicit_bound_info(ty, self.bound, &HashMap::new())
        {
            return Ok(());
        }
        if !self.active.insert(name.to_owned()) {
            return self.visit_elements(args, "");
        }
        let failure = match self.checker.lookup_semantic_type_info(name) {
            Some(TypeInfo::Model(model)) => {
                let subst = type_param_subst_map(&model.type_params, args);
                model
                    .field_order
                    .iter()
                    .filter_map(|field| Some((field, model.fields.get(field)?)))
                    .try_for_each(|(name, field)| self.visit_field(name, field.identity.as_ref(), &field.ty, &subst))
            }
            Some(TypeInfo::Enum(enumeration)) => {
                let subst = type_param_subst_map(&enumeration.type_params, args);
                self.visit_enum(enumeration, &subst)
            }
            Some(TypeInfo::Newtype(newtype)) if !newtype.is_rusttype => {
                let subst = type_param_subst_map(&newtype.type_params, args);
                self.visit_type(&concrete_type(&newtype.underlying, &subst))
            }
            Some(TypeInfo::Class(_)) => Err(self.failure(ty, true)),
            _ => Err(self.failure(ty, false)),
        };
        self.active.remove(name);
        failure?;
        self.visit_elements(args, "")
    }

    /// Inspect payload types in checked variant and positional field order.
    fn visit_enum(
        &mut self,
        enumeration: &'checker crate::symbols::EnumInfo,
        subst: &HashMap<String, ResolvedType>,
    ) -> Result<(), StoredProtocolFailure> {
        for variant in &enumeration.variants {
            if let Some(payload) = enumeration.variant_fields.get(variant) {
                for (index, ty) in payload.iter().enumerate() {
                    self.visit_field(
                        &format!("{variant}.{index}"),
                        enumeration.variant_identities.get(variant),
                        ty,
                        subst,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Follow a checked field, keeping its declaration while descending into its declared type.
    fn visit_field(
        &mut self,
        name: &str,
        declaration: Option<&'checker CanonicalSymbolId>,
        ty: &ResolvedType,
        subst: &HashMap<String, ResolvedType>,
    ) -> Result<(), StoredProtocolFailure> {
        let outer = self.declaration;
        self.declaration = declaration.or(outer);
        let offset = self.path.len();
        self.path.push('.');
        let result = self.visit_element(name, &concrete_type(ty, subst));
        self.path.truncate(offset);
        self.declaration = outer;
        result
    }

    /// Visit each argument under the container's existing field path.
    fn visit_elements(&mut self, elements: &[ResolvedType], suffix: &str) -> Result<(), StoredProtocolFailure> {
        elements
            .iter()
            .try_for_each(|element| self.visit_element(suffix, element))
    }

    /// Restore the parent path after the element type has been checked.
    fn visit_element(&mut self, suffix: &str, ty: &ResolvedType) -> Result<(), StoredProtocolFailure> {
        let offset = self.path.len();
        self.path.push_str(suffix);
        let result = self.visit_type(ty);
        self.path.truncate(offset);
        result
    }

    /// Copy the failing path once, when a refusal actually needs to retain it.
    fn failure(&self, ty: &ResolvedType, authored_trait_possible: bool) -> StoredProtocolFailure {
        StoredProtocolFailure {
            path: self.path.clone(),
            ty: self.checker.diagnostic_type(ty),
            declaration: self.declaration.cloned(),
            authored_trait_possible,
        }
    }
}

/// Borrow the original checked type when there are no owner binders to substitute.
fn concrete_type<'a>(ty: &'a ResolvedType, subst: &HashMap<String, ResolvedType>) -> Cow<'a, ResolvedType> {
    if subst.is_empty() {
        Cow::Borrowed(ty)
    } else {
        Cow::Owned(substitute_resolved_type(ty, subst))
    }
}
