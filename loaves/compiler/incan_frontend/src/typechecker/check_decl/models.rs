//! Model declaration checking.

use super::native_trait_adoptions::NativeTraitOwner;
use super::{
    CallableMarkerOwner, CollectionTypeId, CompileError, DeriveId, DerivedKind, DerivedMember, FieldDecl, HashSet,
    ModelDecl, Program, Receiver, ResolvedTraitAdoption, ResolvedType, ScopeKind, SemanticSourceTargetKind, Span,
    Spanned, Symbol, SymbolKind, TraitInfo, TypeChecker, TypeInfo, UNION_TYPE_NAME, Visibility, collection_type_id,
    derives, errors, substitute_resolved_type, type_param_subst_map,
};
use incan_lang::lang::magic_methods::{self, MagicMethodId};

impl TypeChecker {
    /// Project the native derives already available from the written model declaration and its collected bindings.
    /// The mixed native unit verifies this list against the checked declaration before using the early layout.
    pub fn written_model_native_derives(&mut self, model: &ModelDecl) -> Vec<String> {
        let derives = self.extract_derive_names(&model.decorators);
        self.model_native_derives(model, &derives).1
    }

    /// Select the common native derive contract from the model's admitted Rust, stdlib and written declarations.
    fn model_native_derives(&mut self, model: &ModelDecl, derives: &[String]) -> (Vec<String>, Vec<String>, bool) {
        let mut declared = self.adopted_serde_derives(&model.traits);
        let native_complete = self.append_native_rust_derives(&model.name, &mut declared);
        let native = self.native_derive_selection(derives, declared);
        let body_ir = self.body_ir_native_derive_selection(&native);
        (native, body_ir, native_complete)
    }

    /// Validate a model declaration and defaults, returning its exact lexical inputs before member checking begins.
    pub(super) fn prepare_model_declaration(&mut self, model: &ModelDecl) -> (crate::symbols::PreparedScope, bool) {
        self.symbols.enter_scope(ScopeKind::Model);
        self.require_shape_for_written_walk(model);

        // ---- Declared derives ----
        self.validate_decorators_rejecting_user_defined(&model.decorators, "model");
        self.validate_made_private_decorators(&model.decorators, model.visibility, &format!("model '{}'", model.name));
        self.reject_registry_description_decorators(&model.decorators, "model");
        // Validate @derive decorators
        self.validate_derives(&model.decorators);
        self.validate_rust_derives(&model.decorators, "model", false, &model.traits);
        let derives = self.extract_derive_names(&model.decorators);
        let (native_derives, body_ir_derives, native_complete) = self.model_native_derives(model, &derives);
        if native_complete {
            self.type_info
                .declarations
                .rust_native_derive_types
                .insert(model.name.clone());
        }
        self.type_info
            .declarations
            .body_ir_model_derives
            .insert(model.name.clone(), body_ir_derives);
        self.type_info
            .declarations
            .model_derives
            .insert(model.name.clone(), native_derives);
        self.validate_descriptor_model_shape(model, &derives);
        let has_validate = derives
            .iter()
            .any(|d| derives::from_str(d.as_str()) == Some(DeriveId::Validate));

        // ---- Generic binders and trait adoptions ----
        for param in &model.type_params {
            self.symbols.define_with_target_kind(
                Symbol {
                    name: param.name.clone(),
                    kind: SymbolKind::Type(TypeInfo::Builtin), // Type-var placeholder
                    span: param.span,
                    scope: 0,
                },
                SemanticSourceTargetKind::GenericBinder,
            );
        }
        self.check_declaration_type_param_bounds(&model.type_params);
        self.enter_owner_bound_scope(&model.type_params);
        self.refuse_unsupported_callable_markers(
            &model.type_params,
            CallableMarkerOwner {
                kind: "model",
                name: &model.name,
            },
        );

        // Check traits exist and are satisfied (models can adopt storage-free traits, RFC 000).
        // Note: do this after defining type params so `@requires(field: T)` can resolve `T`.
        let resolved_trait_adoptions = self.check_model_trait_adoptions(model, &derives);
        let active_model_fields = model
            .fields
            .iter()
            .filter(|field| self.member_binding_is_active(field.span))
            .collect::<Vec<_>>();
        self.validate_model_record_identities(model);
        self.refuse_awaitable_adoptions(&model.name, &resolved_trait_adoptions);
        self.refuse_pub_on_trait_implementations(&model.name, &model.traits, &model.methods);

        // ---- Field metadata and checked defaults ----
        let mut method_names = HashSet::new();
        if let Some(TypeInfo::Model(info)) = self.lookup_type_info(&model.name) {
            method_names.extend(info.methods.keys().cloned());
        }
        method_names.extend(self.collect_trait_method_names(&model.traits));
        self.validate_field_metadata(&model.name, &model.fields, &method_names);
        for field in &active_model_fields {
            if field.node.visibility == Visibility::Public
                && let Some(span) = field.node.metadata.made_private_key_span
            {
                self.errors.push(errors::invalid_made_private_annotation(
                    &format!("field '{}.{}'", model.name, field.node.name),
                    "the field is public",
                    span,
                ));
            }
        }
        if let Some(TypeInfo::Model(info)) = self.lookup_type_info(&model.name).cloned() {
            self.validate_multi_instantiation_trait_surface(
                &model.name,
                &resolved_trait_adoptions,
                &info.method_overloads,
                &model.fields,
                &model.methods,
            );
        }

        self.check_model_fields(model, active_model_fields);

        self.current_type_param_bound_details.pop();
        (self.symbols.suspend_scope(), has_validate)
    }

    /// Require an authored model walk to describe the same stored representation through its own shape hook.
    fn require_shape_for_written_walk(&mut self, model: &ModelDecl) {
        let walk = magic_methods::as_str(MagicMethodId::Walk);
        let shape = magic_methods::as_str(MagicMethodId::Shape);
        let Some(method) = model.methods.iter().find(|method| method.node.name == walk) else {
            return;
        };
        if model.methods.iter().all(|method| method.node.name != shape) {
            self.errors.push(CompileError::type_error(
                format!("Model '{}' writes '{walk}' and must also write '{shape}'", model.name),
                method.span,
            ));
        }
    }

    /// Check model members only after its declaration producer has returned final field and default inputs. Keep
    /// post-member derive validation in its legacy position without enclosing a body in the declaration producer.
    pub(super) fn check_model(&mut self, model: &ModelDecl, span: Span, program: Option<&Program>) {
        let index = self.body_checks.len();
        let (scope, has_validate) = self.check_declaration_owner(span, |checker| {
            checker.validate_protected_type_param_bindings(&model.type_params, span);
            checker.prepare_model_declaration(model)
        });
        self.symbols.resume_scope(scope);
        self.check_model_members(model, index, program);
        self.continue_declaration_owner(index, |checker| {
            checker.check_error_diagnostic(model);
            checker.complete_model_declaration(model, has_validate);
            checker.symbols.exit_scope();
            checker.record_declared_display_route(&model.name, span);
        });
    }

    /// Check the authored upstream relationships against the case's retained field layout and error types.
    fn check_error_diagnostic(&mut self, model: &ModelDecl) {
        let Some(case) = &model.error_case else { return };
        let mut selected = HashSet::new();
        for cause in &case.causes {
            let field = match &cause.node {
                crate::ast::Expr::Ident(name) => self.lookup_semantic_type_info(&model.name).and_then(|owner| {
                    let TypeInfo::Model(owner) = owner else { return None };
                    let field = owner.fields.get(name)?;
                    Some((field.identity.clone()?, field.ty.clone()))
                }),
                _ => None,
            };
            let Some((identity, ty)) = field else {
                self.errors.push(CompileError::type_error(
                    "An upstream relationship must name a field of this error case".into(),
                    cause.span,
                ));
                continue;
            };
            if !selected.insert(identity.clone()) {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Field '{}' already supplies an upstream relationship",
                        identity.declaration_name
                    ),
                    cause.span,
                ));
                continue;
            }
            self.check_error_set_members(ty.option_inner_type().unwrap_or(&ty), cause.span);
            self.type_info.record_resolved_identity(cause.span, identity);
        }
    }

    /// Check each model member in source order against the same prepared nominal scope used by its declaration.
    pub(super) fn check_model_members(&mut self, model: &ModelDecl, declaration: usize, program: Option<&Program>) {
        // Check methods
        let active_model_methods = model
            .methods
            .iter()
            .filter(|method| self.member_binding_is_active(method.span))
            .collect::<Vec<_>>();
        for method in active_model_methods {
            self.check_method_with_owner_type_params(
                &method.node,
                method.span,
                &model.name,
                &model.type_params,
                program,
            );
        }
        self.continue_declaration_owner(declaration, |checker| {
            checker.check_method_partials(&model.name, &model.method_partials)
        });
        let active_model_properties = model
            .properties
            .iter()
            .filter(|property| self.member_binding_is_active(property.span))
            .collect::<Vec<_>>();
        for property in active_model_properties {
            self.check_property(property, &model.name, &model.type_params);
        }
    }

    /// Complete declaration-only derive checks after model member validation, without revisiting its fields or
    /// defaults.
    pub(super) fn complete_model_declaration(&mut self, model: &ModelDecl, has_validate: bool) {
        if has_validate {
            self.check_validate_derive_model(model);
        }
        let member_spans = model
            .fields
            .iter()
            .map(|field| (field.node.name.as_str(), field.span))
            .collect();
        self.check_derive_contract(
            DerivedKind::Model,
            &model.name,
            &model.decorators,
            &member_spans,
            &model.methods,
        );
    }

    /// Check explicit model trait conformance after its binders exist, then retain implied derive methods and
    /// adoption facts. Awaitable and multi-instantiation surface checks remain in the model coordinator.
    pub(super) fn check_model_trait_adoptions(
        &mut self,
        model: &ModelDecl,
        derives: &[String],
    ) -> Vec<ResolvedTraitAdoption> {
        let mut resolved_trait_adoptions = Vec::new();
        let mut native_adoptions = Vec::new();
        for trait_ref in &model.traits {
            let trait_name = trait_ref.node.name.as_str();
            if let Some((trait_path, trait_metadata)) = self.imported_rust_trait_candidate(trait_name) {
                native_adoptions.extend(self.check_native_trait_adoption(
                    NativeTraitOwner {
                        kind: "Model",
                        name: &model.name,
                        generic: !model.type_params.is_empty(),
                        methods: &model.methods,
                    },
                    &trait_ref.node,
                    trait_ref.span,
                    &trait_path,
                    trait_metadata.as_deref(),
                ));
            } else if self.lookup_trait_info(trait_name).is_some() {
                let Some((trait_info, trait_args)) = self.resolve_adopted_trait_info(&trait_ref.node, trait_ref.span)
                else {
                    continue;
                };
                resolved_trait_adoptions.push(ResolvedTraitAdoption {
                    name: trait_name.to_string(),
                    info: trait_info.clone(),
                    args: trait_args.clone(),
                    module_path: None,
                    span: trait_ref.span,
                });
                self.check_trait_conformance_model(
                    model,
                    trait_info,
                    trait_name,
                    if trait_args.is_empty() {
                        None
                    } else {
                        Some(trait_args.as_slice())
                    },
                    trait_ref.span,
                );
            } else if self.lookup_symbol(trait_name).is_none() {
                self.errors.push(errors::unknown_symbol(trait_name, trait_ref.span));
            }
        }
        self.append_derived_trait_adoptions(&model.name, &model.decorators, derives, &mut resolved_trait_adoptions);
        self.record_body_ir_trait_adoptions(&model.name, &resolved_trait_adoptions);
        self.record_native_trait_adoptions(&model.name, native_adoptions);
        resolved_trait_adoptions
    }

    /// Consume the active field inventory in source order and check each field's default.
    /// Stored trait, recursion, automatic derive and JSON-form checks retain the existing checked field contracts.
    ///
    /// A field is a member, reached through a value of the model, never a lexical binding: a name in a default,
    /// a method or a method's parameter default means what it means in the declaring module.
    pub(super) fn check_model_fields(&mut self, model: &ModelDecl, fields: Vec<&Spanned<FieldDecl>>) {
        let mut json_members = Vec::new();
        for field in fields {
            let ty = self.resolve_stored_type_checked(&field.node.ty);
            self.refuse_stored_trait_field("model", &model.name, &field.node, &ty);
            self.validate_direct_recursive_model_field(&model.name, &ty, field.span);
            self.refuse_member_without_automatic_derives(
                "model",
                &model.name,
                DerivedMember::Field(&field.node.name),
                &ty,
                field.span,
            );
            json_members.push((DerivedMember::Field(&field.node.name), ty, field.span));
            if let Some(default) = &field.node.default {
                let field_ty = self.resolve_stored_type_checked(&field.node.ty);
                self.check_work.field_defaults += 1;
                let identity = self.symbols.member_declaration_identity(
                    &field.node.name,
                    incan_semantics_core::SemanticSourceTargetKind::Field,
                    field.span,
                );
                let (default_ty, collection) =
                    self.check_stored_collection_value(default, Some(&field_ty), |checker| {
                        checker.check_expr_with_expected(default, Some(&field_ty))
                    });
                self.attach_stored_collection(collection, Some(&identity), &model.name);
                let accepted_callable =
                    self.check_stored_callable_field(default, &default_ty, &field_ty, &identity, &model.name);
                if !accepted_callable
                    && !self.types_compatible(&default_ty, &field_ty)
                    && !self.record_validated_newtype_coercion_if_possible(&default_ty, &field_ty, default)
                {
                    self.errors.push(errors::type_mismatch(
                        &self.diagnostic_type(&field_ty),
                        &self.diagnostic_type(&default_ty),
                        default.span,
                    ));
                }
            }
        }
        let adoptions = self.nominal_trait_adoptions(&model.name);
        self.refuse_members_without_json_form("model", &model.name, &adoptions, &json_members);
        self.record_adopted_json_derives(&model.name, &adoptions);
    }

    /// Reject model fields whose resolved type contains the model itself without an indirection boundary.
    pub(super) fn validate_direct_recursive_model_field(
        &mut self,
        model_name: &str,
        field_ty: &ResolvedType,
        span: Span,
    ) {
        let mut visiting = HashSet::new();
        if self.type_contains_direct_recursive_model(field_ty, model_name, true, &mut visiting) {
            self.errors.push(CompileError::type_error(
                format!(
                    "Model '{model_name}' has a direct recursive field type '{}'. Use an indirection such as List[...] for recursive payloads.",
                    self.diagnostic_type(field_ty)
                ),
                span,
            ));
        }
    }

    /// Reject a class field that holds its own class with no `Option` or collection in between: no value of such a
    /// class can be built, and its layout has no finite size.
    pub(super) fn validate_direct_recursive_class_field(
        &mut self,
        class_name: &str,
        field: &str,
        field_ty: &ResolvedType,
        span: Span,
    ) {
        let mut visiting = HashSet::new();
        if self.type_contains_direct_recursive_model(field_ty, class_name, false, &mut visiting) {
            self.errors
                .push(errors::direct_recursive_class_field(class_name, field, span));
        }
    }

    /// Return whether a type contains the target model through only inline Rust-layout positions. With
    /// `options_inline` false an `Option` is an indirection: a class field that reaches its own class through one is
    /// stored behind a box.
    pub(super) fn type_contains_direct_recursive_model(
        &self,
        ty: &ResolvedType,
        model_name: &str,
        options_inline: bool,
        visiting: &mut HashSet<String>,
    ) -> bool {
        match ty {
            ResolvedType::Named(name) => {
                self.nominal_type_contains_direct_recursive_model(name, &[], model_name, options_inline, visiting)
            }
            ResolvedType::Generic(name, args) if name == UNION_TYPE_NAME => args
                .iter()
                .any(|arg| self.type_contains_direct_recursive_model(arg, model_name, options_inline, visiting)),
            ResolvedType::Generic(name, args) => match collection_type_id(name.as_str()) {
                Some(
                    CollectionTypeId::List
                    | CollectionTypeId::Dict
                    | CollectionTypeId::Set
                    | CollectionTypeId::FrozenList
                    | CollectionTypeId::FrozenDict
                    | CollectionTypeId::FrozenSet
                    | CollectionTypeId::Generator,
                ) => false,
                Some(CollectionTypeId::Option) if !options_inline => false,
                Some(CollectionTypeId::Tuple | CollectionTypeId::Option | CollectionTypeId::Result) => args
                    .iter()
                    .any(|arg| self.type_contains_direct_recursive_model(arg, model_name, options_inline, visiting)),
                None => {
                    self.nominal_type_contains_direct_recursive_model(name, args, model_name, options_inline, visiting)
                }
            },
            ResolvedType::Tuple(items) => items
                .iter()
                .any(|item| self.type_contains_direct_recursive_model(item, model_name, options_inline, visiting)),
            ResolvedType::Ref(_)
            | ResolvedType::RefMut(_)
            | ResolvedType::TypeToken(_)
            | ResolvedType::Trait(_)
            | ResolvedType::FrozenList(_)
            | ResolvedType::FrozenDict(_, _)
            | ResolvedType::FrozenSet(_)
            | ResolvedType::Function(_, _) => false,
            ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::TypeVar(_)
            | ResolvedType::SelfType
            | ResolvedType::RustPath(_)
            | ResolvedType::CallSiteInfer
            | ResolvedType::Unknown => false,
        }
    }

    /// Follow known nominal field types to find direct recursive model layouts.
    pub(super) fn nominal_type_contains_direct_recursive_model(
        &self,
        type_name: &str,
        type_args: &[ResolvedType],
        model_name: &str,
        options_inline: bool,
        visiting: &mut HashSet<String>,
    ) -> bool {
        if type_name == model_name {
            return true;
        }

        let visit_key = if type_args.is_empty() {
            type_name.to_string()
        } else {
            format!(
                "{}[{}]",
                type_name,
                type_args.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
            )
        };
        if !visiting.insert(visit_key.clone()) {
            return false;
        }

        let result = match self.lookup_semantic_type_info(type_name) {
            Some(TypeInfo::Model(info)) => {
                let subst = type_param_subst_map(&info.type_params, type_args);
                info.fields.values().any(|field| {
                    let field_ty = substitute_resolved_type(&field.ty, &subst);
                    let field_ty = self.expand_type_aliases(field_ty);
                    self.type_contains_direct_recursive_model(&field_ty, model_name, options_inline, visiting)
                })
            }
            Some(TypeInfo::Class(info)) => {
                let subst = type_param_subst_map(&info.type_params, type_args);
                info.fields.values().any(|field| {
                    let field_ty = substitute_resolved_type(&field.ty, &subst);
                    let field_ty = self.expand_type_aliases(field_ty);
                    self.type_contains_direct_recursive_model(&field_ty, model_name, options_inline, visiting)
                })
            }
            Some(TypeInfo::Newtype(info)) => {
                let subst = type_param_subst_map(&info.type_params, type_args);
                let underlying = substitute_resolved_type(&info.underlying, &subst);
                let underlying = self.expand_type_aliases(underlying);
                self.type_contains_direct_recursive_model(&underlying, model_name, options_inline, visiting)
            }
            Some(TypeInfo::Enum(_) | TypeInfo::Builtin | TypeInfo::TypeAlias) | None => false,
        };

        visiting.remove(&visit_key);
        result
    }

    /// Validate a model declaration that derives validation support.
    pub(super) fn check_validate_derive_model(&mut self, model: &ModelDecl) {
        // Validate that validate() exists and has the expected signature.
        let Some(TypeInfo::Model(info)) = self.lookup_type_info(&model.name) else {
            return;
        };

        let Some(validate) = info.methods.get("validate") else {
            self.errors.push(errors::validate_derive_missing_validate_method(
                &model.name,
                Span::default(),
            ));
            return;
        };

        let expected = "def validate(self) -> Result[Self, E]";
        let found_sig = self.method_sig_string_named("validate", validate);

        // Receiver must exist and be immutable.
        if validate.receiver != Some(Receiver::Immutable) || validate.is_async || !validate.params.is_empty() {
            self.errors.push(errors::validate_derive_invalid_validate_signature(
                &model.name,
                expected,
                &found_sig,
                Span::default(),
            ));
            return;
        }

        // Return type must be Result[Self, E] (allow Result[ModelName, E] too).
        let ok_matches_self = |ok: &ResolvedType| {
            matches!(ok, ResolvedType::SelfType)
                || matches!(ok, ResolvedType::Named(n) if n == &model.name)
                || matches!(ok, ResolvedType::TypeVar(n) if n == &model.name)
        };

        if validate.return_type.is_result() {
            let ok_ty = validate
                .return_type
                .result_ok_type()
                .cloned()
                .unwrap_or(ResolvedType::Unknown);
            if !ok_matches_self(&ok_ty) {
                self.errors.push(errors::validate_derive_invalid_validate_signature(
                    &model.name,
                    expected,
                    &found_sig,
                    Span::default(),
                ));
            }
        } else {
            self.errors.push(errors::validate_derive_invalid_validate_signature(
                &model.name,
                expected,
                &found_sig,
                Span::default(),
            ));
        }
    }

    /// Validate that a model satisfies required fields and methods for one instantiated trait adoption.
    pub(super) fn check_trait_conformance_model(
        &mut self,
        model: &ModelDecl,
        trait_info: TraitInfo,
        trait_name: &str,
        trait_args: Option<&[ResolvedType]>,
        adoption_span: Span,
    ) {
        // Check required fields (including types)
        for (field_name, field_ty) in &trait_info.requires {
            let found = model.fields.iter().find(|f| &f.node.name == field_name);
            match found {
                None => {
                    self.errors
                        .push(errors::missing_field(&model.name, field_name, adoption_span));
                }
                Some(f) => {
                    let actual_ty = self.resolve_type_checked(&f.node.ty);
                    if !self.types_compatible(&actual_ty, field_ty) {
                        self.errors.push(errors::type_mismatch(
                            &self.diagnostic_type(&field_ty),
                            &self.diagnostic_type(&actual_ty),
                            f.node.ty.span,
                        ));
                    }
                }
            }
        }

        // Required methods: direct trait + transitive supertraits (RFC 042).
        let model_info = self
            .symbols
            .lookup(&model.name)
            .and_then(|id| self.symbols.get(id))
            .and_then(|sym| match &sym.kind {
                SymbolKind::Type(TypeInfo::Model(info)) => Some(info.clone()),
                _ => None,
            });

        if let Some(mi) = model_info {
            self.enforce_trait_abstract_methods(
                &model.name,
                trait_name,
                &trait_info,
                trait_args,
                adoption_span,
                &mi.method_overloads,
            );
            self.enforce_trait_default_method_overrides(
                &model.name,
                trait_name,
                &trait_info,
                trait_args,
                adoption_span,
                &mi.method_overloads,
            );
            self.enforce_trait_abstract_properties(
                &model.name,
                trait_name,
                &trait_info,
                trait_args,
                adoption_span,
                &mi.properties,
            );
        } else {
            for (method_name, method_info) in &trait_info.methods {
                if !method_info.has_body {
                    let found = model.methods.iter().any(|m| &m.node.name == method_name);
                    if !found {
                        self.errors
                            .push(errors::missing_trait_method(trait_name, method_name, adoption_span));
                    }
                }
            }
        }
    }
}
