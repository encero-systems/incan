//! Refuse a generic declaration that instantiates a bounded model, class or enum with a type parameter lacking the
//! bound (#1280).
//!
//! `model Stream[R with Clone]` declares that every `Stream[...]` needs a `Clone` argument, and the generated type
//! carries that requirement wherever it is named. A generic declaration that names `Stream[T]` for its own `T` must
//! therefore declare `T with Clone` too; when it did not, the checker accepted it and the build refused it. The
//! requirement is the model's own declaration, so the checker refuses the use and names the bound to write, rather than
//! inferring a bound the author did not state.
//!
//! The use is refused wherever the checker sees the type: a function or method parameter or return type, a field of a
//! generic model or class, a variant payload of a generic enum, the underlying type of a generic newtype, and the type
//! of any expression in a function or method body (a construction, a local, a call result). Trait default methods are
//! not judged: their bodies are completed per adopter, where the adopter's own declaration supplies the bound.
//!
//! The declared bounds are recorded for the models, classes, enums and newtypes the checked module declares, for those
//! of the source dependency modules it imports, for the standard-library models and classes it imports (read from the
//! checked API a compiled standard-library provider publishes, or from the library's source when no provider serves
//! the module), and for the models and classes of compiled libraries it imports (read from their manifests). They are
//! keyed by the declaration a spelling's binding names, not by the spelling: two modules may each declare a `Node`.
//! Records and lookups compute that key from the same identity: the binding in the module being checked
//! ([`TypeChecker::nominal_declaration_key`]), or the provider identity that binding carries.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::api_metadata::ApiDeclaration;
use crate::ast::{ClassDecl, Declaration, EnumDecl, FieldDecl, ModelDecl, NewtypeDecl, Span, Spanned, TypeParam};
use crate::diagnostics::errors::{self, TypeArgumentOrigin};
use crate::library_manifest::{TypeParamExport, resolved_type_from_manifest_type_ref};
use crate::symbols::{ResolvedType, TypeBoundInfo, TypeInfo, resolve_type};
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::traits::{self as builtin_traits, TraitId};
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

/// One type argument that lacks a bound its position declares.
struct MissingNominalBound {
    type_name: String,
    type_param: String,
    argument: String,
    bound: String,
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
                TypeBoundInfo {
                    name,
                    source_name: self.trait_bound_source_name(&bound.name),
                    type_args: bound
                        .type_args
                        .iter()
                        .map(|arg| self.resolve_type_checked(arg))
                        .collect(),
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

    /// Refuse every place in a signature type where a bounded nominal receives a type parameter of the enclosing
    /// callable or owner that does not declare the bound (#1280).
    ///
    /// Only type parameters active in the declaration being checked are judged; a concrete argument, `Self`, or a
    /// type the checker cannot see into is left to the checks and the build that own it. `span` is the annotation's.
    pub(in crate::typechecker) fn refuse_unbounded_nominal_type_arguments(&mut self, ty: &ResolvedType, span: Span) {
        if self.nominal_type_param_bounds.is_empty() {
            return;
        }
        let mut missing = Vec::new();
        self.collect_unbounded_nominal_type_arguments(ty, &mut missing);
        for missing in missing {
            self.errors.push(errors::nominal_type_argument_missing_bound(
                &missing.type_name,
                &missing.type_param,
                &missing.argument,
                &missing.bound,
                span,
            ));
        }
    }

    /// Refuse the type of one expression in a function or method body when it names a bounded nominal with an
    /// unbounded type parameter (#1280).
    ///
    /// Each expression that shows a gap reports it at its own span; an expression checked more than once reports it
    /// once. The errors themselves are the record, so a speculative check whose errors are discarded does not suppress
    /// the real report.
    pub(in crate::typechecker) fn refuse_unbounded_nominal_expression_type(&mut self, ty: &ResolvedType, span: Span) {
        if self.nominal_type_param_bounds.is_empty()
            || self.current_type_param_bound_details.is_empty()
            || self.current_trait_name.is_some()
        {
            return;
        }
        let mut missing = Vec::new();
        self.collect_unbounded_nominal_type_arguments(ty, &mut missing);
        for missing in missing {
            let error = errors::nominal_type_argument_missing_bound(
                &missing.type_name,
                &missing.type_param,
                &missing.argument,
                &missing.bound,
                span,
            );
            if !self
                .errors
                .iter()
                .any(|existing| existing.span == error.span && existing.message == error.message)
            {
                self.errors.push(error);
            }
        }
    }

    /// Refuse the field types of a generic model that name a bounded nominal with an unbounded owner parameter.
    pub(in crate::typechecker) fn refuse_unbounded_model_members(&mut self, model: &ModelDecl) {
        let members = self.field_member_types(&model.name, &model.fields);
        self.refuse_unbounded_member_types(&model.type_params, members);
    }

    /// Refuse the field types of a generic class that name a bounded nominal with an unbounded owner parameter.
    pub(in crate::typechecker) fn refuse_unbounded_class_members(&mut self, class: &ClassDecl) {
        let members = self.field_member_types(&class.name, &class.fields);
        self.refuse_unbounded_member_types(&class.type_params, members);
    }

    /// Refuse the variant payloads of a generic enum that name a bounded nominal with an unbounded owner parameter.
    pub(in crate::typechecker) fn refuse_unbounded_enum_members(&mut self, en: &EnumDecl) {
        if en.type_params.is_empty() || self.nominal_type_param_bounds.is_empty() {
            return;
        }
        let payloads = match self.lookup_type_info(&en.name) {
            Some(TypeInfo::Enum(info)) => info.variant_fields.clone(),
            _ => return,
        };
        let members = en
            .variants
            .iter()
            .filter_map(|variant| {
                let types = payloads.get(&variant.node.name)?;
                Some(
                    types
                        .iter()
                        .cloned()
                        .zip(variant.node.fields.iter().map(|field| field.span))
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
            .collect();
        self.refuse_unbounded_member_types(&en.type_params, members);
    }

    /// Refuse the underlying type of a generic newtype that names a bounded nominal with an unbounded parameter.
    pub(in crate::typechecker) fn refuse_unbounded_newtype_members(&mut self, nt: &NewtypeDecl) {
        if nt.type_params.is_empty() || self.nominal_type_param_bounds.is_empty() {
            return;
        }
        let underlying = match self.lookup_type_info(&nt.name) {
            Some(TypeInfo::Newtype(info)) => info.underlying.clone(),
            _ => return,
        };
        self.refuse_unbounded_member_types(&nt.type_params, vec![(underlying, nt.underlying.span)]);
    }

    /// Pair a model's or class's collected field types with the spans of their annotations.
    fn field_member_types(&self, owner: &str, declared: &[Spanned<FieldDecl>]) -> Vec<(ResolvedType, Span)> {
        let fields = match self.lookup_type_info(owner) {
            Some(TypeInfo::Model(info)) => &info.fields,
            Some(TypeInfo::Class(info)) => &info.fields,
            _ => return Vec::new(),
        };
        declared
            .iter()
            .filter_map(|field| Some((fields.get(&field.node.name)?.ty.clone(), field.node.ty.span)))
            .collect()
    }

    /// Judge member types with the owner's type parameters and their declared bounds active.
    fn refuse_unbounded_member_types(&mut self, type_params: &[TypeParam], members: Vec<(ResolvedType, Span)>) {
        if type_params.is_empty() || members.is_empty() || self.nominal_type_param_bounds.is_empty() {
            return;
        }
        let active = self.owner_bound_frame(type_params);
        self.current_type_param_bound_details.push(active);
        for (ty, span) in members {
            self.refuse_unbounded_nominal_type_arguments(&ty, span);
        }
        self.current_type_param_bound_details.pop();
    }

    /// Build the active-bound frame of a nominal's own type parameters for judging its member types.
    ///
    /// Member types are judged before the body check brings the parameters into scope, so a bound's type arguments
    /// are resolved without validation here: an unvalidated parameter name stays a placeholder instead of being
    /// reported as unknown, and the names themselves are validated by the declaration's own check.
    fn owner_bound_frame(&mut self, type_params: &[TypeParam]) -> HashMap<String, Vec<TypeBoundInfo>> {
        type_params
            .iter()
            .map(|param| {
                let bounds = param
                    .bounds
                    .iter()
                    .map(|bound| TypeBoundInfo {
                        name: self.resolve_trait_bound_name(&bound.name, Span::default()),
                        source_name: self.trait_bound_source_name(&bound.name),
                        type_args: bound
                            .type_args
                            .iter()
                            .map(|arg| resolve_type(&arg.node, &self.symbols))
                            .collect(),
                        module_path: self.trait_bound_module_path(&bound.name),
                        implementation_type_params: Vec::new(),
                        inferred: false,
                    })
                    .collect();
                (param.name.clone(), bounds)
            })
            .collect()
    }

    /// Walk a type, collecting each type-parameter argument that lacks a bound its nominal position declares.
    fn collect_unbounded_nominal_type_arguments(&self, ty: &ResolvedType, missing: &mut Vec<MissingNominalBound>) {
        match ty {
            ResolvedType::Generic(type_name, args) => {
                if let Some(declared) = self.declared_nominal_bounds(type_name) {
                    let bindings: HashMap<String, ResolvedType> = declared
                        .iter()
                        .map(|(param, _)| param.clone())
                        .zip(args.iter().cloned())
                        .collect();
                    for ((param, bounds), arg) in declared.iter().zip(args) {
                        let Some(argument) = self.active_type_param_name(arg) else {
                            continue;
                        };
                        for bound in bounds {
                            if !self.active_type_param_satisfies_bound_info(argument, bound, &bindings)
                                && !self.active_type_param_declares_same_trait(argument, bound)
                            {
                                missing.push(MissingNominalBound {
                                    type_name: type_name.clone(),
                                    type_param: param.clone(),
                                    argument: argument.to_string(),
                                    bound: Self::type_bound_source_name(bound).to_string(),
                                });
                            }
                        }
                    }
                }
                for arg in args {
                    self.collect_unbounded_nominal_type_arguments(arg, missing);
                }
            }
            ResolvedType::Function(params, ret) => {
                for param in params {
                    self.collect_unbounded_nominal_type_arguments(&param.ty, missing);
                }
                self.collect_unbounded_nominal_type_arguments(ret, missing);
            }
            ResolvedType::Tuple(items) => {
                for item in items {
                    self.collect_unbounded_nominal_type_arguments(item, missing);
                }
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => self.collect_unbounded_nominal_type_arguments(inner, missing),
            ResolvedType::FrozenDict(key, value) => {
                self.collect_unbounded_nominal_type_arguments(key, missing);
                self.collect_unbounded_nominal_type_arguments(value, missing);
            }
            _ => {}
        }
    }

    /// Refuse a construction of a bounded nominal whose concrete type argument does not satisfy a bound the nominal
    /// declares (#1867).
    ///
    /// `bindings` map the nominal's type parameters to the type arguments the construction wrote (`Boxed[int](1)`) or
    /// the checker inferred from its arguments (`Boxed(1)`). `newtype Boxed[T with Serialize]` declares that every
    /// `Boxed[...]` needs a `Serialize` argument, and the generated type carries that requirement, so `int` is refused
    /// here as it is for a bounded function's type argument. An argument that is still open, holds a type parameter
    /// (whose bounds [`Self::refuse_unbounded_nominal_type_arguments`] judges) or is unknown is left alone.
    pub(in crate::typechecker) fn refuse_unsatisfied_nominal_type_arguments(
        &mut self,
        type_name: &str,
        bindings: &HashMap<String, ResolvedType>,
        origin: TypeArgumentOrigin,
        span: Span,
    ) {
        let Some(declared) = self.declared_nominal_bounds(type_name).cloned() else {
            return;
        };
        for (type_param, bounds) in &declared {
            let Some(argument) = bindings.get(type_param) else {
                continue;
            };
            if !Self::is_settled_type_argument(argument) || self.active_type_param_name(argument).is_some() {
                continue;
            }
            for bound in bounds {
                if self.type_satisfies_explicit_bound_info(argument, bound, bindings) {
                    continue;
                }
                let error = errors::generic_bound_not_satisfied(
                    self.diagnostic_nominal_name(type_name),
                    type_param,
                    &self.type_bound_display(bound, bindings),
                    self.generic_bound_target(&bound.name),
                    &self.diagnostic_type(argument),
                    origin,
                    span,
                );
                // A construction with written type arguments is judged by them first and then again by what its
                // value implies; the construction is reported once.
                if !self
                    .errors
                    .iter()
                    .any(|existing| existing.span == error.span && existing.message == error.message)
                {
                    self.errors.push(error);
                }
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

    /// Whether an active type parameter declares a bound on the required trait's declaration name, or `Copy` where
    /// `Clone` is required (every `Copy` type is `Clone`).
    ///
    /// A bound recorded from another module's declaration carries that module's spelling of the trait; the consumer's
    /// own bound on the same trait may resolve through a different import path, so the declaration name decides.
    fn active_type_param_declares_same_trait(&self, placeholder: &str, required: &TypeBoundInfo) -> bool {
        let required_name = Self::type_bound_source_name(required);
        self.innermost_type_param_bounds(placeholder).is_some_and(|bounds| {
            bounds.iter().any(|bound| {
                let name = Self::type_bound_source_name(bound);
                name == required_name
                    || (required_name == builtin_traits::as_str(TraitId::Clone)
                        && name == derives::as_str(DeriveId::Copy))
            })
        })
    }
}
