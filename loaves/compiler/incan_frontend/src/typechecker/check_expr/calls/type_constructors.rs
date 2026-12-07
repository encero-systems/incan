//! Public module type constructors, Rust struct constructors, Rust import calls and graph constructors.

use super::{
    CallArg, DeriveId, Expr, HashSet, IdentKind, PublicModuleConstructorContext, ResolvedCallSite, ResolvedType,
    RustFieldInfo, RustFunctionSig, RustTypeInfo, Span, Spanned, TraitId, Type, TypeChecker, TypeInfo, derives, errors,
    substitute_resolved_type, traits,
};

impl TypeChecker {
    /// Validate a constructor reached through a checked public module namespace while retaining its provider-owned
    /// nominal identity.
    pub(in crate::typechecker::check_expr) fn check_public_module_type_constructor_call(
        &mut self,
        context: PublicModuleConstructorContext<'_>,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let ResolvedCallSite {
            callee_span,
            type_args,
            args,
            span,
            expected_return_ty,
        } = call;
        let callee_span = callee_span.unwrap_or(span);
        self.type_info.calls.body_ir_module_constructor_bindings.remove(&span);
        let PublicModuleConstructorContext {
            display_name,
            canonical_name: type_name,
            type_info,
        } = context;
        if let Some(ret) = self.check_type_constructor_hook_call(type_name, type_info, type_args, args, span) {
            self.refuse_module_constructor_type_arguments(&ret, type_args, span);
            self.record_module_constructor_callee(span, callee_span, &ret);
            return ret;
        }

        let explicit_context = self.explicit_constructor_type_context(type_name, type_info, type_args, span);
        if let TypeInfo::Newtype(newtype) = type_info {
            if callee_span != span
                && let Some(owner) = self.type_info.resolved_identity(callee_span).cloned()
            {
                self.type_info.record_resolved_identity(span, owner);
            }
            let context = explicit_context
                .or_else(|| self.expected_constructor_type_context(type_name, type_info, expected_return_ty));
            let result = self.check_newtype_constructor_call(display_name, type_name, newtype, call, context);
            let result = self.retain_module_constructor_owner(span, result);
            self.refuse_module_constructor_type_arguments(&result, type_args, span);
            self.record_module_constructor_callee(span, callee_span, &result);
            return result;
        }
        let explicit_ty = explicit_context.as_ref().map(|(ty, _)| ty.clone());
        if let TypeInfo::Model(model) = type_info
            && model
                .derives
                .iter()
                .any(|derive| derives::from_str(derive.as_str()) == Some(DeriveId::Validate))
        {
            self.check_call_args(args);
            self.errors
                .push(errors::validate_derive_disallows_raw_construction(display_name, span));
            return ResolvedType::Unknown;
        }

        let errors_before_constructor = self.errors.len();
        let constructor_ty = match type_info {
            TypeInfo::Model(model) => {
                let mut fields = model.fields.clone();
                if let Some((_, type_bindings)) = &explicit_context {
                    for field in fields.values_mut() {
                        field.ty = substitute_resolved_type(&field.ty, type_bindings);
                    }
                }
                self.check_model_or_class_constructor_call(
                    type_name,
                    display_name,
                    &fields,
                    &model.field_order,
                    args,
                    span,
                )
            }
            TypeInfo::Class(class) => {
                let mut fields = class.fields.clone();
                if let Some((_, type_bindings)) = &explicit_context {
                    for field in fields.values_mut() {
                        field.ty = substitute_resolved_type(&field.ty, type_bindings);
                    }
                }
                self.check_model_or_class_constructor_call(
                    type_name,
                    display_name,
                    &fields,
                    &class.field_order,
                    args,
                    span,
                )
            }
            _ => ResolvedType::Unknown,
        };
        if self.errors.len() == errors_before_constructor && args.is_empty() {
            self.retain_body_ir_defaulted_module_class(type_info, span);
        }
        let result = explicit_ty.unwrap_or(constructor_ty);
        let result = self.retain_module_constructor_owner(span, result);
        self.refuse_module_constructor_type_arguments(&result, type_args, span);
        self.record_module_constructor_callee(span, callee_span, &result);
        result
    }

    /// Record the callee of a module constructor call as the type it names.
    ///
    /// A constructor written as a method call (`labels.Label("a")`) has no callee expression of its own: its span is
    /// the construction itself, whose declaration the call's resolved identity records (#3852). It is never marked
    /// as a type name, so a member read or call on the constructed value sees an instance receiver.
    pub(in crate::typechecker::check_expr) fn record_module_constructor_callee(
        &mut self,
        span: Span,
        callee_span: Span,
        ty: &ResolvedType,
    ) {
        self.record_expr_type(callee_span, ty.clone());
        if callee_span != span {
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee_span, IdentKind::TypeName);
        }
    }

    /// Preserve the selected module constructor's exact nominal owner in its checked result and Body IR projection.
    ///
    /// Two source modules may publish the same type name. The canonical identity already selected at the call keys
    /// both compatibility and executable layout, so a qualified constructor cannot be mistaken for another
    /// same-named declaration when it flows into a qualified annotation.
    fn retain_module_constructor_owner(&mut self, span: Span, result: ResolvedType) -> ResolvedType {
        let Some(identity) = self.type_info.resolved_identity(span).cloned() else {
            return result;
        };
        let Some(carrier) = incan_semantics_core::body_ir::nominal_carrier_key(&identity) else {
            return result;
        };
        let retained = match result {
            ResolvedType::Named(_) => ResolvedType::Named(carrier.clone()),
            ResolvedType::Generic(_, arguments) => ResolvedType::Generic(carrier.clone(), arguments),
            result => return result,
        };
        self.type_info
            .declarations
            .named_type_identities
            .insert(carrier, identity);
        self.type_info
            .calls
            .body_ir_constructor_types
            .insert(span, retained.clone());
        retained
    }

    /// Return whether inspected type metadata proves omitted named fields can be filled through `Default`.
    pub(super) fn rust_type_supports_default_field_fill(type_info: &RustTypeInfo) -> bool {
        let is_default = |path: &str| {
            traits::rust_paths(TraitId::Default).contains(&path) || path == traits::as_str(TraitId::Default)
        };
        type_info.implemented_traits.iter().any(|implemented| {
            implemented.is_unconditional() && !implemented.mutable_reference && is_default(implemented.path.as_str())
        }) || type_info
            .expanded_derive_traits
            .iter()
            .any(|implemented| is_default(implemented.path.as_str()))
    }

    /// Type-check a call to an imported Rust named-field struct using checked field metadata.
    pub(super) fn check_rust_named_field_constructor_call(
        &mut self,
        path: &str,
        type_info: &RustTypeInfo,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        let mut selected_fields = Vec::with_capacity(args.len());
        let mut provided = HashSet::new();
        let mut positional_index = 0usize;
        let mut has_shape_error = false;
        let mut emitted_arity_error = false;

        for arg in args {
            match arg {
                CallArg::Positional(expr) => {
                    let Some(field) = type_info.fields.get(positional_index) else {
                        self.check_expr(expr);
                        if !emitted_arity_error {
                            self.errors
                                .push(errors::builtin_arity(path, type_info.fields.len(), args.len(), span));
                            emitted_arity_error = true;
                        }
                        has_shape_error = true;
                        continue;
                    };
                    positional_index += 1;
                    let arg_ty = self.check_rust_struct_field_expr(path, field, expr);
                    self.validate_rust_boundary_value(path, field.type_display.as_str(), expr, &arg_ty, true);
                    if !provided.insert(field.name.clone()) {
                        self.errors.push(errors::duplicate_constructor_field(
                            path,
                            field.name.as_str(),
                            expr.span,
                        ));
                        has_shape_error = true;
                        continue;
                    }
                    selected_fields.push(field.name.clone());
                }
                CallArg::Named(field_name, expr) => {
                    let Some(field) = Self::rust_field_for_source_name(type_info, field_name.node.as_str()) else {
                        self.check_expr(expr);
                        self.errors
                            .push(errors::missing_field(path, &field_name.node, field_name.span));
                        has_shape_error = true;
                        continue;
                    };
                    let arg_ty = self.check_rust_struct_field_expr(path, field, expr);
                    self.validate_rust_boundary_value(path, field.type_display.as_str(), expr, &arg_ty, true);
                    if !provided.insert(field.name.clone()) {
                        self.errors.push(errors::duplicate_constructor_field(
                            path,
                            field.name.as_str(),
                            expr.span,
                        ));
                        has_shape_error = true;
                        continue;
                    }
                    selected_fields.push(field.name.clone());
                }
                CallArg::PositionalUnpack(expr) | CallArg::KeywordUnpack(expr) => {
                    self.check_expr(expr);
                    if !emitted_arity_error {
                        self.errors
                            .push(errors::builtin_arity(path, type_info.fields.len(), args.len(), span));
                        emitted_arity_error = true;
                    }
                    has_shape_error = true;
                }
            }
        }

        // A record that publishes field defaults names exactly the fields a caller may leave out; only a record that
        // publishes none falls back to its `Default` implementation, which grants no executable construction.
        let published = self.rust_published_field_defaults(path, type_info);
        let supports_default_fill = published.is_empty() && Self::rust_type_supports_default_field_fill(type_info);
        let mut defaulted = Vec::new();
        let mut unpublished_omission = false;
        for (slot, field) in type_info.fields.iter().enumerate() {
            if provided.contains(&field.name) {
                continue;
            }
            if published.contains(&slot) {
                defaulted.push(slot);
                continue;
            }
            unpublished_omission = true;
            if !supports_default_fill {
                self.errors.push(errors::missing_required_constructor_field(
                    path,
                    field.name.as_str(),
                    span,
                ));
                has_shape_error = true;
            }
        }

        if !has_shape_error
            && !unpublished_omission
            && let Some(result) =
                self.retain_rust_construction(path, type_info, args, &selected_fields, &defaulted, span)
        {
            return result;
        }
        ResolvedType::RustPath(path.to_string())
    }

    /// Slots of the fields whose defaults a nongeneric Rust record publishes through
    /// [`rust_field_default_function`](crate::typechecker::rust_field_default_function): a public associated function
    /// with no arguments or type parameters that returns exactly the field's type. Anything else publishes nothing.
    fn rust_published_field_defaults(&self, path: &str, type_info: &RustTypeInfo) -> Vec<usize> {
        if !type_info.metadata_completeness.has_methods() || !type_info.type_params.is_empty() {
            return Vec::new();
        }
        let publishes = |field: &RustFieldInfo| {
            let name = crate::typechecker::rust_field_default_function(&field.name);
            type_info.methods.iter().any(|method| {
                let signature = &method.signature;
                method.name == name
                    && signature.params.is_empty()
                    && signature.type_params.is_empty()
                    && method.impl_type_params.is_empty()
                    && !signature.is_async
                    && !signature.is_unsafe
                    && self.native_rust_signature_type(&signature.return_type, path)
                        == self.native_rust_signature_type(&field.type_display, path)
            })
        };
        type_info
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| publishes(field))
            .map(|(slot, _)| slot)
            .collect()
    }

    /// Type-check a positional imported Rust tuple-struct constructor using checked field metadata.
    ///
    /// Empty field labels are the shared metadata representation for tuple positions. Keeping that distinction in
    /// metadata lets lowering emit `Type(value)` instead of incorrectly treating the type as an unconstructible
    /// named-field record.
    pub(super) fn check_rust_tuple_struct_constructor_call(
        &mut self,
        path: &str,
        type_info: &RustTypeInfo,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        let mut has_shape_error = false;
        let mut positional_index = 0usize;
        let mut emitted_arity_error = false;

        for arg in args {
            match arg {
                CallArg::Positional(expr) => {
                    let Some(field) = type_info.fields.get(positional_index) else {
                        self.check_expr(expr);
                        if !emitted_arity_error {
                            self.errors
                                .push(errors::builtin_arity(path, type_info.fields.len(), args.len(), span));
                            emitted_arity_error = true;
                        }
                        has_shape_error = true;
                        continue;
                    };
                    positional_index += 1;
                    let arg_ty = self.check_rust_struct_field_expr(path, field, expr);
                    self.validate_rust_boundary_value(path, field.type_display.as_str(), expr, &arg_ty, true);
                }
                CallArg::Named(_, expr) | CallArg::PositionalUnpack(expr) | CallArg::KeywordUnpack(expr) => {
                    self.check_expr(expr);
                    if !emitted_arity_error {
                        self.errors
                            .push(errors::builtin_arity(path, type_info.fields.len(), args.len(), span));
                        emitted_arity_error = true;
                    }
                    has_shape_error = true;
                }
            }
        }

        if positional_index != type_info.fields.len() && !emitted_arity_error {
            self.errors
                .push(errors::builtin_arity(path, type_info.fields.len(), args.len(), span));
            has_shape_error = true;
        }

        if !has_shape_error
            && type_info.fields.is_empty()
            && let Some(result) = self.retain_rust_construction(path, type_info, args, &[], &[], span)
        {
            return result;
        }
        ResolvedType::RustPath(path.to_string())
    }

    /// Type-check a Rust type-shaped constructor when metadata is unavailable but source names every field.
    ///
    /// Metadata is still required for positional construction because field order must come from Rust. Named source
    /// arguments already carry the field names, so this path can preserve IncQL/Substrait-style protobuf
    /// constructors without emitting invalid tuple calls.
    pub(super) fn check_metadata_free_rust_named_field_constructor_call(
        &mut self,
        path: &str,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        let mut provided = HashSet::new();
        let mut has_shape_error = false;
        let mut emitted_metadata_error = false;

        for arg in args {
            match arg {
                CallArg::Named(field_name, expr) => {
                    self.check_expr(expr);
                    if !provided.insert(field_name.node.clone()) {
                        self.errors.push(errors::duplicate_constructor_field(
                            path,
                            field_name.node.as_str(),
                            field_name.span,
                        ));
                        has_shape_error = true;
                    }
                }
                CallArg::Positional(expr) => {
                    self.check_expr(expr);
                    if !emitted_metadata_error {
                        self.errors
                            .push(errors::rust_constructor_metadata_unavailable(path, span));
                        emitted_metadata_error = true;
                    }
                    has_shape_error = true;
                }
                CallArg::PositionalUnpack(expr) | CallArg::KeywordUnpack(expr) => {
                    self.check_expr(expr);
                    if !emitted_metadata_error {
                        self.errors
                            .push(errors::rust_constructor_metadata_unavailable(path, span));
                        emitted_metadata_error = true;
                    }
                    has_shape_error = true;
                }
            }
        }

        if !has_shape_error {
            return ResolvedType::RustPath(path.to_string());
        }
        ResolvedType::Unknown
    }

    /// Validate one Rust import call and record its callable semantics when validation succeeds. Synchronous safe
    /// diverging calls additionally retain their selected path for Body IR; legacy reference identities stay intact.
    pub(super) fn validate_and_record_rust_import_function_call(
        &mut self,
        path: &str,
        signature: &RustFunctionSig,
        explicit_type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        callee_span: Option<Span>,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let error_count_before = self.errors.len();
        let result = self.validate_rust_function_call_with_type_arguments(
            path,
            signature,
            explicit_type_args,
            args,
            span,
            expected_return_ty,
        );
        if self.errors.len() == error_count_before {
            if result == ResolvedType::Never && !signature.is_async && !signature.is_unsafe {
                self.type_info
                    .rust
                    .body_ir_diverging_import_calls
                    .insert(span, path.split("::").map(str::to_owned).collect());
            }
            if let Some(callee_span) = callee_span {
                self.record_expr_type(
                    callee_span,
                    self.resolved_function_type_from_rust_sig_for_owner_path(signature, false, path),
                );
                self.type_info
                    .expressions
                    .ident_kinds
                    .insert(callee_span, IdentKind::RustImport);
            }
        }
        result
    }

    /// Type-check a Rust struct field argument with the metadata-provided target type as context.
    pub(super) fn check_rust_struct_field_expr(
        &mut self,
        owner_path: &str,
        field: &RustFieldInfo,
        expr: &Spanned<Expr>,
    ) -> ResolvedType {
        let expected = self
            .resolved_rust_boundary_target_from_param_display_for_owner_path(field.type_display.as_str(), owner_path);
        self.check_expr_with_expected(expr, Some(&expected))
    }

    /// Type-check RFC 047 graph direct constructors (`DiGraph[T]()`, `Dag[T]()`, `MultiDiGraph[T]()`).
    pub(super) fn check_graph_constructor_call(
        &mut self,
        name: &str,
        type_info: &TypeInfo,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        if !args.is_empty() {
            self.errors.push(errors::builtin_arity(name, 0, args.len(), span));
            self.check_call_args(args);
            return ResolvedType::Unknown;
        }

        let type_params = match type_info {
            TypeInfo::Newtype(info) => info.type_params.as_slice(),
            TypeInfo::Class(info) => info.type_params.as_slice(),
            TypeInfo::Model(info) => info.type_params.as_slice(),
            TypeInfo::Enum(info) => info.type_params.as_slice(),
            TypeInfo::TypeAlias | TypeInfo::Builtin => &[],
        };
        if type_args.len() != type_params.len() {
            self.errors.push(errors::explicit_type_arg_arity(
                name,
                type_params,
                &Self::written_type_args(type_args),
                span,
            ));
            return ResolvedType::Unknown;
        }

        let resolved_args = type_args
            .iter()
            .map(|ty| self.resolve_type_checked(ty))
            .collect::<Vec<_>>();
        ResolvedType::Generic(name.to_string(), resolved_args)
    }
}
