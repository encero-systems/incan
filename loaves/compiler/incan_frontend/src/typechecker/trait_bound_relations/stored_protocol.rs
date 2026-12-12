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
use incan_lang::lang::stdlib::{self, PRIMITIVE_CRUMB_VALUE_MODULE, PRIMITIVE_REFLECTION_MODULE, STDLIB_ROOT};
use incan_lang::lang::types::{collections::CollectionTypeId, numerics};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

impl TypeChecker {
    /// Resolve the protocol by its owning declaration, including through the public reflection facade.
    fn stored_protocol_bound_name(&self, bound: &TypeBoundInfo) -> Option<&'static str> {
        if !matches!(
            Self::type_bound_source_name(bound),
            stdlib::WALK_TRAIT | stdlib::RECONSTRUCT_TRAIT | stdlib::CRUMB_TRAIT
        ) || !bound.type_args.is_empty()
        {
            return None;
        }
        let (origin, name) = self.bound_trait_declaration_key(self.type_bound_identity(bound)?);
        let SymbolOrigin::Package { library, module_path } = origin else {
            return None;
        };
        if library != stdlib::STDLIB_PRIMITIVES_LOAF {
            return None;
        }
        match (name.as_str(), module_path.as_slice()) {
            (stdlib::WALK_TRAIT, path) if path == PRIMITIVE_REFLECTION_MODULE => Some(stdlib::WALK_TRAIT),
            (stdlib::RECONSTRUCT_TRAIT, path) if path == PRIMITIVE_REFLECTION_MODULE => Some(stdlib::RECONSTRUCT_TRAIT),
            (stdlib::CRUMB_TRAIT, path) if path == PRIMITIVE_CRUMB_VALUE_MODULE => Some(stdlib::CRUMB_TRAIT),
            _ => None,
        }
    }

    /// Prove the automatic derive at a use, using the same walk that explains a missing capability.
    /// Existing generic binder handling precedes this relation.
    pub(super) fn type_satisfies_stored_protocol_bound(
        &self,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
    ) -> Option<bool> {
        self.stored_protocol_bound_name(bound)?;
        Some(self.visit_stored_protocol(ty, bound).is_ok())
    }

    /// Explain an unsatisfied bound only for the primitive reflection Loaf's checked trait identity.
    pub(in crate::typechecker) fn explain_stored_protocol_bound(
        &self,
        error: CompileError,
        ty: &ResolvedType,
        bound: &TypeBoundInfo,
    ) -> CompileError {
        let Some(name) = self.stored_protocol_bound_name(bound) else {
            return error;
        };
        match self.visit_stored_protocol(ty, bound) {
            Err(failure)
                if failure.declaration.is_some()
                    || failure.forbids_disclosure
                    || failure.requires_written_reconstruction =>
            {
                failure.explain(error, name)
            }
            _ => error,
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
        let name = match method {
            stdlib::CRUMBLE_METHOD | stdlib::FROM_CRUMB_METHOD => stdlib::CRUMB_TRAIT,
            _ => match magic_methods::from_str(method)? {
                MagicMethodId::Walk | MagicMethodId::Shape => stdlib::WALK_TRAIT,
                MagicMethodId::Reconstruct => stdlib::RECONSTRUCT_TRAIT,
                _ => return None,
            },
        };
        let bound = Self::generated_stored_bound(name);
        let failure = self.visit_stored_protocol(ty, &bound).err()?;
        if failure.declaration.is_none() && !failure.forbids_disclosure && !failure.requires_written_reconstruction {
            return None;
        }
        let error = CompileError::type_error(
            format!("Cannot call '{method}' through the stored-value contract"),
            span,
        );
        Some(failure.explain(error, name))
    }

    /// A concrete generated call uses the same standard bound as calls through generic parameters.
    pub(in crate::typechecker) fn generated_stored_bound(name: &str) -> TypeBoundInfo {
        let module = if name == stdlib::CRUMB_TRAIT {
            PRIMITIVE_CRUMB_VALUE_MODULE
        } else {
            PRIMITIVE_REFLECTION_MODULE
        };
        TypeBoundInfo {
            name: name.into(),
            source_name: Some(name.into()),
            type_args: Vec::new(),
            module_path: Some(
                std::iter::once(STDLIB_ROOT)
                    .chain(module.iter().copied())
                    .map(str::to_owned)
                    .collect(),
            ),
            implementation_type_params: Vec::new(),
            inferred: false,
        }
    }

    /// Check that the selected nominal can provide an automatic member.
    pub(in crate::typechecker) fn generated_stored_owner<'a>(
        &self,
        ty: &'a ResolvedType,
        trait_name: &str,
    ) -> Option<&'a str> {
        let name = match ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            _ => return None,
        };
        let methods = match self.lookup_semantic_type_info(name)? {
            TypeInfo::Model(model) => &model.methods,
            TypeInfo::Enum(enumeration) => &enumeration.methods,
            TypeInfo::Newtype(newtype) if !newtype.is_rusttype => &newtype.methods,
            _ => return None,
        };
        if trait_name != stdlib::CRUMB_TRAIT && writes_stored_protocol(methods) {
            return None;
        }
        let bound = Self::generated_stored_bound(trait_name);
        self.visit_stored_protocol(ty, &bound).is_ok().then_some(name)
    }

    /// Check the concrete stored graph. A recursive declaration can refer back to itself once its arguments
    /// are checked, and each successful closed instantiation is reused within this proof.
    fn visit_stored_protocol(&self, ty: &ResolvedType, bound: &TypeBoundInfo) -> Result<(), StoredProtocolFailure> {
        let reconstruct = (Self::type_bound_source_name(bound) == stdlib::CRUMB_TRAIT)
            .then(|| Self::generated_stored_bound(stdlib::RECONSTRUCT_TRAIT));
        StoredProtocolVisit {
            checker: self,
            bound: reconstruct.as_ref().unwrap_or(bound),
            root: ty,
            path: String::new(),
            active: HashSet::new(),
            proven: HashSet::new(),
            declaration: None,
        }
        .visit_type(ty)
    }
}

/// One path to a field whose typed value cannot traverse the selected protocol.
struct StoredProtocolFailure {
    path: String,
    ty: String,
    declaration: Option<CanonicalSymbolId>,
    authored_trait_possible: bool,
    requires_written_reconstruction: bool,
    forbids_disclosure: bool,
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
        if self.forbids_disclosure {
            error = error.with_note("The secret value's non-disclosure contract prohibits walking and reconstruction");
        } else if self.requires_written_reconstruction {
            error = error.with_hint(format!(
                "Newtype '{}' needs a written '{}' because it defines '{}'",
                self.ty,
                magic_methods::as_str(MagicMethodId::Reconstruct),
                incan_lang::lang::conventions::NEWTYPE_FROM_UNDERLYING_METHOD,
            ));
        } else if self.authored_trait_possible {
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
    root: &'checker ResolvedType,
    path: String,
    active: HashSet<String>,
    proven: HashSet<ResolvedType>,
    declaration: Option<&'checker CanonicalSymbolId>,
}

impl<'checker> StoredProtocolVisit<'checker> {
    /// Follow the actual declared element types. Open binders need a checked bound and error types suppress cascades.
    fn visit_type(&mut self, ty: &ResolvedType) -> Result<(), StoredProtocolFailure> {
        if let Some(binder) = self.checker.active_type_param_name(ty) {
            return self
                .checker
                .active_type_param_satisfies_bound_info(binder, self.bound, &HashMap::new())
                .then_some(())
                .ok_or_else(|| self.failure(ty, false));
        }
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
            | ResolvedType::Trait(_)
            | ResolvedType::SelfType
            | ResolvedType::TypeVar(_) => Err(self.failure(ty, false)),
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::Never
            | ResolvedType::Unknown
            | ResolvedType::CallSiteInfer => Ok(()),
        }
    }

    /// Select the authored trait first, then inspect models, enums and source newtypes by their checked declaration.
    fn visit_nominal(
        &mut self,
        ty: &ResolvedType,
        name: &str,
        args: &[ResolvedType],
    ) -> Result<(), StoredProtocolFailure> {
        if self.proven.contains(ty) {
            return Ok(());
        }
        if self.is_secret(name) {
            let mut failure = self.failure(ty, false);
            failure.forbids_disclosure = true;
            return Err(failure);
        }
        let declaration = self.checker.lookup_semantic_type_info(name);
        if declaration.is_some_and(|info| self.has_authored_adoption(info)) {
            return Ok(());
        }
        if !self.active.insert(name.to_owned()) {
            return self.visit_elements(args, "");
        }
        let failure = match declaration {
            Some(TypeInfo::Model(model)) if !writes_stored_protocol(&model.methods) => {
                let subst = type_param_subst_map(&model.type_params, args);
                model
                    .field_order
                    .iter()
                    .filter_map(|field| Some((field, model.fields.get(field)?)))
                    .try_for_each(|(name, field)| self.visit_field(name, field.identity.as_ref(), &field.ty, &subst))
            }
            Some(TypeInfo::Enum(enumeration)) if !writes_stored_protocol(&enumeration.methods) => {
                let subst = type_param_subst_map(&enumeration.type_params, args);
                self.visit_enum(enumeration, &subst)
            }
            Some(TypeInfo::Newtype(newtype)) if !newtype.is_rusttype && !writes_stored_protocol(&newtype.methods) => {
                if Self::requires_checked_newtype_ingress(newtype, self.bound) {
                    self.active.remove(name);
                    let mut failure = self.failure(ty, true);
                    failure.requires_written_reconstruction = true;
                    return Err(failure);
                }
                let subst = type_param_subst_map(&newtype.type_params, args);
                self.visit_type(&concrete_type(&newtype.underlying, &subst))
            }
            Some(TypeInfo::Class(_)) => Err(self.failure(ty, true)),
            _ => Err(self.failure(ty, false)),
        };
        self.active.remove(name);
        failure?;
        self.visit_elements(args, "")?;
        self.proven.insert(ty.clone());
        Ok(())
    }

    /// Authored ingress may transform the input and provides no authority to restore final state.
    fn requires_checked_newtype_ingress(newtype: &crate::symbols::NewtypeInfo, bound: &TypeBoundInfo) -> bool {
        TypeChecker::type_bound_source_name(bound) == stdlib::RECONSTRUCT_TRAIT
            && newtype
                .methods
                .contains_key(incan_lang::lang::conventions::NEWTYPE_FROM_UNDERLYING_METHOD)
    }

    /// The published standard facade must select this exact declaration. Ordinary types can use the same name.
    fn is_secret(&self, name: &str) -> bool {
        let identity = self.checker.type_info.checked_nominal_identity(name).or_else(|| {
            self.checker
                .symbols
                .lookup(name)
                .and_then(|id| self.checker.symbols.identity_of(id))
        });
        let Some(identity) = identity
            .filter(|identity| stdlib::NEVER_WALKABLE_SECRET_TYPES.contains(&identity.declaration_name.as_str()))
        else {
            return false;
        };
        let path = vec![STDLIB_ROOT.to_owned(), stdlib::STDLIB_SECRETS.to_owned()];
        self.checker
            .loaf_member_identity(&path, &identity.declaration_name)
            .as_ref()
            == Some(identity)
    }

    /// Honor the checked adoption identities, including authored implementations of a subtrait.
    fn has_authored_adoption(&self, info: &TypeInfo) -> bool {
        let adoptions = match info {
            TypeInfo::Model(model) => &model.trait_adoptions,
            TypeInfo::Enum(enumeration) => &enumeration.trait_adoptions,
            TypeInfo::Newtype(newtype) => &newtype.trait_adoptions,
            TypeInfo::Class(class) => &class.trait_adoptions,
            _ => return false,
        };
        let bindings = HashMap::new();
        adoptions.iter().any(|adoption| {
            self.checker
                .type_bound_implies_bound_info(adoption, self.bound, &bindings, &bindings)
        })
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
            path: format!("{}{}", self.checker.diagnostic_type(self.root), self.path),
            ty: self.checker.diagnostic_type(ty),
            declaration: self.declaration.cloned(),
            authored_trait_possible,
            requires_written_reconstruction: false,
            forbids_disclosure: false,
        }
    }
}

/// A custom stored representation suppresses all automatic hooks on that declaration.
fn writes_stored_protocol(methods: &HashMap<String, crate::symbols::MethodInfo>) -> bool {
    [MagicMethodId::Walk, MagicMethodId::Shape, MagicMethodId::Reconstruct]
        .into_iter()
        .any(|method| methods.contains_key(magic_methods::as_str(method)))
}

/// Borrow the original checked type when there are no owner binders to substitute.
fn concrete_type<'a>(ty: &'a ResolvedType, subst: &HashMap<String, ResolvedType>) -> Cow<'a, ResolvedType> {
    if subst.is_empty() {
        Cow::Borrowed(ty)
    } else {
        Cow::Owned(substitute_resolved_type(ty, subst))
    }
}
