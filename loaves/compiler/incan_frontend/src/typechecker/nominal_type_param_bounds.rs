//! Enforce declared bounds wherever a type or trait receives a generic argument (#1280, #3884).
//!
//! `Holder[T with Payload[Path]]` requires each argument for `T` to adopt that instantiation of `Payload`. A lexical
//! type parameter can supply the argument when its own declaration proves the requirement. Written annotations,
//! trait applications and inferred constructions share the callable bound relation.
//!
//! The checking table takes bounds from source declarations and the checked API of compiled dependencies. It keys
//! them by the declaration identity retained in the binding so consumers can use aliases and same-spelled
//! declarations in different modules stay distinct.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::api_metadata::ApiDeclaration;
use crate::ast::{Declaration, Span, Spanned, TraitBound, Type, TypeParam};
use crate::diagnostics::errors::{self, TypeArgumentOrigin};
use crate::library_manifest::{TypeParamExport, resolved_type_from_manifest_type_ref};
use crate::symbols::{ResolvedType, TypeBoundInfo};
use incan_lang::lang::traits as builtin_traits;
use incan_lang::lang::types::UNION_TYPE_NAME;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use super::TypeChecker;
use super::collect::decl_helpers::{shadow_declared_type_params, type_param_name_set};

/// The declared bounds of one nominal's type parameters, in declaration order: `(parameter, bounds)`.
pub(in crate::typechecker) type NominalTypeParamBounds = Vec<(String, Vec<TypeBoundInfo>)>;

/// The declaration a nominal spelling names, as the key its declared bounds are recorded under.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::typechecker) enum NominalDeclarationKey {
    /// A binding with a canonical identity: the module or library that declares it, and its declaration name.
    Declared(SymbolOrigin, String),
    /// A binding without a canonical identity: the path of the module that binds it, and the name it binds.
    Binding(Vec<String>, String),
}

/// The declared bounds of every bounded nominal visible to the checked module, by declaration.
pub(in crate::typechecker) type NominalBoundTable = HashMap<NominalDeclarationKey, Arc<NominalTypeParamBounds>>;

/// Return the declaration key of one canonical identity.
fn declaration_key(identity: &CanonicalSymbolId) -> NominalDeclarationKey {
    NominalDeclarationKey::Declared(identity.origin.clone(), identity.declaration_name.clone())
}

/// Read the nominal parameter contracts already published by a checked namespace.
fn api_nominal_type_params(declaration: &ApiDeclaration) -> &[TypeParamExport] {
    match declaration {
        ApiDeclaration::Class(class) => &class.type_params,
        ApiDeclaration::Model(model) => &model.type_params,
        ApiDeclaration::Enum(en) => &en.type_params,
        ApiDeclaration::Newtype(newtype) => &newtype.type_params,
        ApiDeclaration::Trait(trait_decl) => &trait_decl.type_params,
        ApiDeclaration::TypeAlias(alias) => &alias.type_alias.type_params,
        _ => &[],
    }
}

/// Normalize an owned bound argument while the declaration's binder names are still available.
fn bind_nominal_bound_arguments(mut bound: TypeBoundInfo, parameters: &HashSet<String>) -> TypeBoundInfo {
    bound.type_args = bound
        .type_args
        .into_iter()
        .map(|argument| shadow_declared_type_params(argument, parameters))
        .collect();
    bound
}

/// Retain exported bounds with their declaring package paths. Consumer aliases must not erase the provenance
/// used by capability and nominal conformance checks; builtin bounds retain their unqualified declaration names.
fn exported_type_param_bounds(
    type_params: &[TypeParamExport],
    owner: &NominalDeclarationKey,
) -> NominalTypeParamBounds {
    let binders = type_params.iter().map(|param| param.name.clone()).collect();
    type_params
        .iter()
        .map(|param| {
            let bounds = param
                .bounds
                .iter()
                .map(|bound| {
                    let declaration = bound
                        .source_name
                        .clone()
                        .unwrap_or_else(|| bound.name.rsplit('.').next().unwrap_or(&bound.name).to_string());
                    let mut retained = builtin_bound(&declaration);
                    retained.type_args = bound
                        .type_args
                        .iter()
                        .map(resolved_type_from_manifest_type_ref)
                        .collect();
                    retained.source_name = bound.source_name.clone();
                    retained.module_path = bound.module_path.as_ref().map(|path| {
                        if let NominalDeclarationKey::Declared(SymbolOrigin::Package { library, .. }, _) = owner
                            && !matches!(path.first().map(String::as_str), Some("std" | "pub" | "rust"))
                        {
                            return ["pub".to_string(), library.clone()]
                                .into_iter()
                                .chain(path.iter().cloned())
                                .collect();
                        }
                        path.clone()
                    });
                    retained.inferred = bound.inferred;
                    bind_nominal_bound_arguments(retained, &binders)
                })
                .collect();
            (param.name.clone(), bounds)
        })
        .collect()
}

/// Build the bound record of a trait known by its declaration name alone, as a consumer's own bound on a builtin trait
/// (`Clone`, `Eq`, `Ord`, ...) resolves.
pub(in crate::typechecker) fn builtin_bound(name: &str) -> TypeBoundInfo {
    TypeBoundInfo {
        name: name.to_string(),
        source_name: None,
        type_args: Vec::new(),
        module_path: None,
        implementation_type_params: Vec::new(),
        inferred: false,
    }
}

/// Return the type parameters of a declaration that can bound them, with its name.
fn bounded_declaration(declaration: &Declaration) -> Option<(&str, &[TypeParam])> {
    match declaration {
        Declaration::Model(model) => Some((model.name.as_str(), model.type_params.as_slice())),
        Declaration::Class(class) => Some((class.name.as_str(), class.type_params.as_slice())),
        Declaration::Enum(en) => Some((en.name.as_str(), en.type_params.as_slice())),
        Declaration::Newtype(nt) => Some((nt.name.as_str(), nt.type_params.as_slice())),
        Declaration::Trait(tr) => Some((tr.name.as_str(), tr.type_params.as_slice())),
        Declaration::TypeAlias(alias) => Some((alias.name.as_str(), alias.type_params.as_slice())),
        _ => None,
    }
}

impl TypeChecker {
    /// Check generic bounds in scope after binding the declaration's type parameters.
    /// Bound heads use the generic bound namespace, and their arguments use ordinary checked type resolution.
    pub(super) fn resolve_written_type_param_bounds(&mut self, param: &TypeParam) -> Vec<TypeBoundInfo> {
        param
            .bounds
            .iter()
            .map(|bound| {
                let name = self.resolve_generic_bound_name(&bound.name, bound.name_span);
                let known = name.starts_with("::")
                    || builtin_traits::from_str(&name).is_some()
                    || self.builtin_derive_bound(&name).is_some()
                    || ResolvedType::builtin_simple(&name).is_some()
                    || self.lookup_symbol(&name).is_some();
                if !known {
                    self.errors.push(errors::unknown_symbol(&bound.name, bound.name_span));
                }
                let resolved_args = self.resolve_trait_application_arguments(&name, bound, bound.name_span);
                TypeBoundInfo {
                    name,
                    source_name: self.trait_bound_source_name(&bound.name),
                    type_args: resolved_args,
                    module_path: self.trait_bound_module_path(&bound.name),
                    implementation_type_params: Vec::new(),
                    inferred: false,
                }
            })
            .collect()
    }

    /// Keep a type declaration's checked bounds for its methods and checked API export within this module check.
    pub(super) fn check_declaration_type_param_bounds(&mut self, params: &[TypeParam]) {
        for param in params.iter().filter(|param| !param.bounds.is_empty()) {
            let bounds = self.resolve_written_type_param_bounds(param);
            self.checked_declaration_type_param_bounds.insert(param.span, bounds);
        }
    }

    /// Read a type declaration's checked bounds without reopening the written annotations.
    pub(crate) fn checked_declaration_type_param_bounds(&self, param: &TypeParam) -> Option<&[TypeBoundInfo]> {
        if param.bounds.is_empty() {
            return Some(&[]);
        }
        self.checked_declaration_type_param_bounds
            .get(&param.span)
            .map(Vec::as_slice)
    }

    /// Make the owner's already checked bounds available in a method's separate lexical scope.
    pub(super) fn owner_type_param_bounds(&mut self, params: &[TypeParam]) -> HashMap<String, Vec<TypeBoundInfo>> {
        let mut active = HashMap::new();
        for param in params {
            let Some(bounds) = self.checked_declaration_type_param_bounds(param) else {
                self.errors.push(crate::diagnostics::CompileError::new(
                    format!("internal compiler error: missing checked bounds for '{}'", param.name),
                    param.span,
                ));
                continue;
            };
            active.insert(param.name.clone(), bounds.to_vec());
        }
        active
    }

    /// Record the declared type-parameter bounds of the nominals `declarations` defines (#1280).
    ///
    /// Call after collection, so bound names and their arguments can reach declarations further down the module.
    ///
    /// Skip a declaration whose name collides with another binding. A declaration without bounds clears its old
    /// entry so later checks use only the requirements it still declares.
    pub(in crate::typechecker) fn record_local_nominal_type_param_bounds(
        &mut self,
        declarations: &[Spanned<Declaration>],
    ) {
        for declaration in declarations {
            let Some((name, type_params)) = bounded_declaration(&declaration.node) else {
                continue;
            };
            let declared_here = self
                .lookup_symbol(name)
                .is_some_and(|symbol| symbol.span == declaration.span);
            if !declared_here {
                continue;
            }
            let key = self.nominal_declaration_key(name);
            let bounds = self.declared_nominal_type_param_bounds(type_params);
            self.record_nominal_type_param_bounds(key, bounds);
        }
        self.record_callable_signature_bounds(declarations);
    }

    /// Store one declaration's bounds, or clear its entry when none of its type parameters declares a bound.
    fn record_nominal_type_param_bounds(&mut self, key: NominalDeclarationKey, bounds: NominalTypeParamBounds) {
        if bounds.iter().any(|(_, bounds)| !bounds.is_empty()) {
            self.nominal_type_param_bounds.insert(key, Arc::new(bounds));
        } else {
            self.nominal_type_param_bounds.remove(&key);
        }
    }

    /// Return the declaration a nominal spelling names in the module being checked.
    ///
    /// The key is the canonical identity the spelling's module-level binding carries, or else the identity a compiled
    /// library admitted for that spelling. A binding without either is keyed by the binding module and the spelling,
    /// which only that module's own records and lookups produce.
    fn nominal_declaration_key(&self, spelling: &str) -> NominalDeclarationKey {
        self.symbols
            .module_type_identity(spelling)
            .or_else(|| self.type_info.declarations.named_type_identities.get(spelling))
            .or_else(|| {
                self.public_library_type_identities
                    .get(spelling)
                    .and_then(|binding| binding.canonical.as_ref())
            })
            .map_or_else(
                || {
                    let module = self.current_module_path.clone().unwrap_or_default();
                    NominalDeclarationKey::Binding(module, spelling.to_string())
                },
                declaration_key,
            )
    }

    /// Record the bounds a compiled library declares, under the declaration the import
    /// just bound `local_name` to.
    pub(in crate::typechecker) fn record_manifest_type_param_bounds(
        &mut self,
        local_name: &str,
        type_params: &[TypeParamExport],
    ) {
        if type_params.is_empty() {
            return;
        }
        let key = self.nominal_declaration_key(local_name);
        let bounds = exported_type_param_bounds(type_params, &key);
        self.record_nominal_type_param_bounds(key, bounds);
    }

    /// Record the bounds a compiled provider publishes for one of its declarations, `type_params`,
    /// under the canonical identity its identity graph gives the declaration.
    ///
    /// An import from a module such a provider serves binds the provider's member with that identity, so the check
    /// finds the bounds without the import recording them. Resolve the identity only for declarations with
    /// type parameters.
    pub(in crate::typechecker) fn record_declared_type_param_bounds(
        &mut self,
        type_params: &[TypeParamExport],
        identity: impl FnOnce() -> Option<CanonicalSymbolId>,
    ) {
        if type_params.iter().any(|param| !param.bounds.is_empty())
            && let Some(identity) = identity()
        {
            let key = declaration_key(&identity);
            self.nominal_type_param_bounds
                .entry(key.clone())
                .or_insert_with(|| Arc::new(exported_type_param_bounds(type_params, &key)));
        }
    }

    /// Restore the same nominal contracts for a source-module interface reopened from its checked API.
    pub(in crate::typechecker) fn record_api_nominal_type_param_bounds(
        &mut self,
        declaration: &ApiDeclaration,
        identity: &CanonicalSymbolId,
    ) {
        self.record_declared_type_param_bounds(api_nominal_type_params(declaration), || Some(identity.clone()));
    }

    /// Share a provider's checked nominal contracts by its exact declaration identities.
    pub(in crate::typechecker) fn provider_nominal_type_param_bounds<'a>(
        &self,
        declared: impl IntoIterator<Item = &'a CanonicalSymbolId>,
    ) -> NominalBoundTable {
        declared
            .into_iter()
            .filter_map(|identity| {
                let key = declaration_key(identity);
                let bounds = self.nominal_type_param_bounds.get(&key)?;
                Some((key, Arc::clone(bounds)))
            })
            .collect()
    }

    /// Resolve obligations for use sites, including forward uses of the nominal during checking. The declaration's
    /// checked pass still owns diagnostics for invalid written names.
    fn declared_nominal_type_param_bounds(&mut self, type_params: &[TypeParam]) -> NominalTypeParamBounds {
        let binders = type_param_name_set(type_params, &[]);
        type_params
            .iter()
            .map(|param| {
                let bounds = param
                    .bounds
                    .iter()
                    .map(|bound| TypeBoundInfo {
                        name: self.resolve_generic_bound_name(&bound.name, bound.name_span),
                        source_name: self.trait_bound_source_name(&bound.name),
                        type_args: bound
                            .type_args
                            .iter()
                            .map(|arg| {
                                self.resolve_qualified_type_annotations(arg);
                                self.resolve_known_annotation(&arg.node)
                            })
                            .collect(),
                        module_path: self.trait_bound_module_path(&bound.name),
                        implementation_type_params: Vec::new(),
                        inferred: false,
                    })
                    .map(|bound| bind_nominal_bound_arguments(bound, &binders))
                    .collect();
                (param.name.clone(), bounds)
            })
            .collect()
    }

    /// Activate a declaration's bounds while checking the annotations it owns. The body of a member has its own
    /// frame, which adds the member's parameters without changing the enclosing declaration's obligations.
    pub(super) fn enter_owner_bound_scope(&mut self, params: &[TypeParam]) {
        let bounds = self.owner_type_param_bounds(params);
        self.current_type_param_bound_details.push(bounds);
    }

    /// Check the arguments of a written type before expanding aliases. Both trees are already available from
    /// annotation resolution, so nested instantiations retain their own source spans without resolving again.
    pub(super) fn refuse_written_type_bounds(&mut self, written: &Spanned<Type>, resolved: &ResolvedType) {
        if self.nominal_type_param_bounds.is_empty() {
            return;
        }
        match (&written.node, resolved) {
            (Type::Generic(name, source), _) if name == UNION_TYPE_NAME => {
                // Union normalization can reorder and remove arms, so its semantic members no longer align with
                // the source positions. Resolve each written arm against the already established name proofs.
                for arm in source {
                    let argument = self.resolve_unexpanded_annotation(&arm.node);
                    self.refuse_written_type_bounds(arm, &argument);
                }
            }
            (Type::Generic(_, source) | Type::DottedGeneric(_, source), ResolvedType::Generic(name, args)) => {
                self.refuse_positional_nominal_arguments(
                    name,
                    args,
                    source,
                    written.span,
                    TypeArgumentOrigin::Explicit,
                );
                for (source, argument) in source.iter().zip(args) {
                    self.refuse_written_type_bounds(source, argument);
                }
            }
            (
                Type::Generic(_, source),
                ResolvedType::FrozenList(item) | ResolvedType::FrozenSet(item) | ResolvedType::TypeToken(item),
            ) => {
                if let [source] = source.as_slice() {
                    self.refuse_written_type_bounds(source, item);
                }
            }
            (Type::Generic(_, source), ResolvedType::FrozenDict(key, value)) => {
                if let [key_source, value_source] = source.as_slice() {
                    self.refuse_written_type_bounds(key_source, key);
                    self.refuse_written_type_bounds(value_source, value);
                }
            }
            (Type::Tuple(source), ResolvedType::Tuple(items)) => {
                for (source, item) in source.iter().zip(items) {
                    self.refuse_written_type_bounds(source, item);
                }
            }
            (Type::Function(source_params, source_result), ResolvedType::Function(params, result)) => {
                for (source, parameter) in source_params.iter().zip(params) {
                    self.refuse_written_type_bounds(source, &parameter.ty);
                }
                self.refuse_written_type_bounds(source_result, result);
            }
            (Type::Ref(source), ResolvedType::Ref(item)) | (Type::RefMut(source), ResolvedType::RefMut(item)) => {
                self.refuse_written_type_bounds(source, item);
            }
            (Type::MutParam(source), item) => self.refuse_written_type_bounds(source, item),
            _ => {}
        }
    }

    /// Resolve arguments of a written trait application using the ordinary annotation checker, then check the
    /// bounds on the trait's own parameters at the application site.
    pub(super) fn resolve_trait_application_arguments(
        &mut self,
        name: &str,
        bound: &TraitBound,
        span: Span,
    ) -> Vec<ResolvedType> {
        let callable = self.written_callable_bound(name, bound);
        let input_count = self.written_callable_bound_inputs(name, bound);
        let resolved = bound
            .type_args
            .iter()
            .enumerate()
            .map(|(slot, arg)| {
                if slot < input_count {
                    use incan_lang::lang::types::ownership::OwnershipMode;
                    self.resolve_type_checked_deferring(
                        arg,
                        |mode| matches!(mode, OwnershipMode::Owned | OwnershipMode::Borrowed),
                        false,
                    )
                } else {
                    self.resolve_type_checked(arg)
                }
            })
            .collect::<Vec<_>>();
        if callable == Some(incan_lang::lang::callables::CallableTraitId::Callable) {
            if !matches!(resolved.as_slice(), [ResolvedType::Function(..)]) {
                self.errors
                    .push(errors::invalid_callable_signature(&bound.type_args, span));
            }
            return resolved;
        }
        self.refuse_positional_nominal_arguments(name, &resolved, &bound.type_args, span, TypeArgumentOrigin::Explicit);
        resolved
    }

    /// Ownership modes in a trait application are callable inputs only when the bound selects a canonical
    /// callable trait. Its final type argument remains the result.
    fn written_callable_bound_inputs(&self, name: &str, bound: &TraitBound) -> usize {
        if !bound.type_args.iter().any(|argument| {
            matches!(&argument.node, Type::Generic(name, _) if incan_lang::lang::types::ownership::from_str(name).is_some())
        }) {
            return 0;
        }
        self.written_callable_bound(name, bound)
            .and_then(|id| incan_lang::lang::callables::info_for(id).arity)
            .unwrap_or(0)
    }

    /// Authenticate a callable application before assigning its arguments callable semantics.
    pub(super) fn written_callable_bound(
        &self,
        name: &str,
        bound: &TraitBound,
    ) -> Option<incan_lang::lang::callables::CallableTraitId> {
        self.callable_trait_for_bound(&TypeBoundInfo {
            name: name.to_owned(),
            source_name: self.trait_bound_source_name(&bound.name),
            module_path: self.trait_bound_module_path(&bound.name),
            type_args: Vec::new(),
            implementation_type_params: Vec::new(),
            inferred: false,
        })
    }

    /// Bind already resolved positional arguments to the declaration's parameter names. Written paths use the
    /// same obligation check as constructions whose arguments were inferred from values.
    fn refuse_positional_nominal_arguments(
        &mut self,
        name: &str,
        args: &[ResolvedType],
        written: &[Spanned<Type>],
        span: Span,
        origin: TypeArgumentOrigin,
    ) {
        let Some(declared) = self.nominal_bounds_at(name, span) else {
            return;
        };
        if declared.len() != args.len() {
            return;
        }
        let bindings = declared
            .iter()
            .zip(args)
            .map(|((parameter, _), arg)| (parameter.clone(), self.expand_type_aliases(arg.clone())))
            .collect();
        let errors = self.nominal_argument_errors((name, declared), &bindings, origin, written, span, false);
        self.extend_nominal_argument_errors(errors, span);
    }

    /// Validate a qualified constructor's written arguments using its proven declaration. The field or payload
    /// check already checks inferred arguments, so this pass only serves the written application.
    pub(in crate::typechecker) fn refuse_module_constructor_type_arguments(
        &mut self,
        result: &ResolvedType,
        written: &[Spanned<Type>],
        span: Span,
    ) {
        if !written.is_empty()
            && let ResolvedType::Generic(name, args) = result
        {
            self.refuse_positional_nominal_arguments(name, args, written, span, TypeArgumentOrigin::Explicit);
        }
    }

    /// Check a completed nominal expression for an unproven argument inherited from the enclosing generic scope.
    /// The expression has no separate written argument spans. Its concrete arguments are checked at instantiation.
    pub(in crate::typechecker) fn refuse_unbounded_nominal_expression_type(&mut self, ty: &ResolvedType, span: Span) {
        if self.nominal_type_param_bounds.is_empty()
            || self.current_type_param_bound_details.is_empty()
            || self.current_trait_name.is_some()
        {
            return;
        }
        self.visit_open_nominal_arguments(ty, span);
    }

    /// Check open arguments retained in an expression's semantic type. A fully concrete nominal expression already
    /// received its obligations in the annotation or constructor that supplied its arguments.
    fn visit_open_nominal_arguments(&mut self, ty: &ResolvedType, span: Span) {
        match ty {
            ResolvedType::Generic(name, args) => {
                if args.iter().any(|arg| self.active_type_param_name(arg).is_some())
                    && let Some(declared) = self.declared_nominal_bounds(name)
                {
                    let bindings = declared
                        .iter()
                        .map(|(name, _)| name.clone())
                        .zip(args.iter().cloned())
                        .collect();
                    let errors = self.nominal_argument_errors(
                        (name, declared),
                        &bindings,
                        TypeArgumentOrigin::Inferred,
                        &[],
                        span,
                        true,
                    );
                    self.extend_nominal_argument_errors(errors, span);
                }
                for arg in args {
                    self.visit_open_nominal_arguments(arg, span);
                }
            }
            ResolvedType::Function(params, result) => {
                for param in params {
                    self.visit_open_nominal_arguments(&param.ty, span);
                }
                self.visit_open_nominal_arguments(result, span);
            }
            ResolvedType::Tuple(items) => {
                for item in items {
                    self.visit_open_nominal_arguments(item, span);
                }
            }
            ResolvedType::FrozenList(item)
            | ResolvedType::FrozenSet(item)
            | ResolvedType::TypeToken(item)
            | ResolvedType::Ref(item)
            | ResolvedType::RefMut(item) => self.visit_open_nominal_arguments(item, span),
            ResolvedType::FrozenDict(key, value) => {
                self.visit_open_nominal_arguments(key, span);
                self.visit_open_nominal_arguments(value, span);
            }
            _ => {}
        }
    }

    /// Check a nominal's bound type arguments through the same conformance relation as a generic callable.
    /// A written argument takes its own span; an inferred argument uses the enclosing expression.
    pub(in crate::typechecker) fn refuse_unsatisfied_nominal_type_arguments(
        &mut self,
        name: &str,
        bindings: &HashMap<String, ResolvedType>,
        origin: TypeArgumentOrigin,
        written: &[Spanned<Type>],
        span: Span,
    ) {
        let Some(declared) = self.nominal_bounds_at(name, span) else {
            return;
        };
        let errors = self.nominal_argument_errors((name, declared), bindings, origin, written, span, false);
        self.extend_nominal_argument_errors(errors, span);
    }

    /// Match each supplied argument against every declared bound, after substituting its sibling arguments.
    /// Open inference slots have no type to check yet. A lexical parameter needs a bound established by its
    /// declaration, since an inferred body operation cannot authorize a nominal instantiation.
    fn nominal_argument_errors(
        &self,
        (name, declared): (&str, &NominalTypeParamBounds),
        bindings: &HashMap<String, ResolvedType>,
        origin: TypeArgumentOrigin,
        written: &[Spanned<Type>],
        span: Span,
        open_only: bool,
    ) -> Vec<crate::diagnostics::CompileError> {
        let mut errors = Vec::new();
        for (index, (parameter, bounds)) in declared.iter().enumerate() {
            let Some(argument) = bindings.get(parameter) else {
                continue;
            };
            let placeholder = self.active_type_param_name(argument);
            if placeholder.is_none() && (open_only || !Self::is_settled_type_argument(argument)) {
                continue;
            }
            let argument_span = written.get(index).map_or(span, |source| source.span);
            for bound in bounds {
                if self.type_argument_satisfies_declared_bound_info(argument, bound, bindings) {
                    continue;
                }
                let owner = self.diagnostic_nominal_name(name);
                let required = self.type_bound_display(bound, bindings);
                let error = if let Some(placeholder) = placeholder {
                    errors::nominal_type_argument_missing_bound(owner, parameter, placeholder, &required, argument_span)
                } else {
                    errors::generic_bound_not_satisfied(
                        owner,
                        parameter,
                        &required,
                        self.generic_bound_target(&bound.name),
                        &self.diagnostic_type(argument),
                        origin,
                        argument_span,
                    )
                };
                errors.push(self.explain_comparison_bound(error, argument, &bound.name));
            }
        }
        errors
    }

    /// A construction may reveal one obligation first from a written argument and then again from its value.
    /// Keep the first diagnostic, including the more precise written span, within that single application.
    fn extend_nominal_argument_errors(&mut self, errors: Vec<crate::diagnostics::CompileError>, span: Span) {
        for error in errors {
            if !self.errors.iter().any(|existing| {
                existing.message == error.message
                    && (existing.span == error.span
                        || (error.span == span && existing.span.start >= span.start && existing.span.end <= span.end))
            }) {
                self.errors.push(error);
            }
        }
    }

    /// Return whether a type argument is fully known: no open, inferred-later or unknown part anywhere inside it.
    pub(in crate::typechecker) fn is_settled_type_argument(ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Unknown
            | ResolvedType::CallSiteInfer
            | ResolvedType::TypeVar(_)
            | ResolvedType::SelfType
            | ResolvedType::Never => false,
            ResolvedType::Generic(_, items) | ResolvedType::Tuple(items) => {
                items.iter().all(Self::is_settled_type_argument)
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => Self::is_settled_type_argument(inner),
            ResolvedType::FrozenDict(key, value) => {
                Self::is_settled_type_argument(key) && Self::is_settled_type_argument(value)
            }
            ResolvedType::Function(params, result) => {
                params.iter().all(|param| Self::is_settled_type_argument(&param.ty))
                    && Self::is_settled_type_argument(result)
            }
            _ => true,
        }
    }

    /// Return the declared bounds recorded for the declaration a nominal spelling names; an import alias carries the
    /// identity of the declaration it imports.
    pub(in crate::typechecker) fn declared_nominal_bounds(&self, type_name: &str) -> Option<&NominalTypeParamBounds> {
        self.nominal_type_param_bounds
            .get(&self.nominal_declaration_key(type_name))
            .map(Arc::as_ref)
    }

    /// Follow the declaration already selected at a qualified use, or the lexical binding for an unqualified use.
    fn nominal_bounds_at(&self, type_name: &str, span: Span) -> Option<&NominalTypeParamBounds> {
        match self.type_info.resolved_identity(span) {
            Some(identity) => self
                .nominal_type_param_bounds
                .get(&declaration_key(identity))
                .map(Arc::as_ref),
            None => self.declared_nominal_bounds(type_name),
        }
    }
}
