//! Direct calls to declared types, functions, Rust items, legacy constructors, decorated generics and values.

use super::{
    CallArg, CallableParam, DeriveId, DirectCallSite, Expr, FieldInfo, FunctionInfo, IdentKind, ResolvedCallSite,
    ResolvedType, RustItemInfo, RustItemKind, RustTypeInfo, Span, Spanned, SurfaceTypeId, SymbolKind,
    TypeArgumentOrigin, TypeChecker, TypeInfo, compiler_owned_function_signature, derives, errors, stdlib,
    substitute_resolved_type,
};
use crate::typechecker::undetermined_type_params::{OpenConstruction, written_arguments, written_expression};

impl TypeChecker {
    /// Construct a closed argument model through ordinary named model field binding.
    pub(in crate::typechecker::check_expr) fn check_argument_model_construction(
        &mut self,
        callee: &Spanned<Expr>,
        args: &[CallArg],
        span: Span,
    ) -> Option<ResolvedType> {
        match &callee.node {
            Expr::Ident(name) => {
                let alias = self.type_aliases.get(name)?;
                Self::argument_model_callable(&alias.target)?;
            }
            Expr::Index(base, _) => {
                let Expr::Ident(name) = &base.node else { return None };
                if self.callable_type_operation(name)? != stdlib::signature::Operation::Arguments {
                    return None;
                }
            }
            _ => return None,
        }
        let receiver = self.check_type_receiver_expr(callee);
        let callable = Self::argument_model_callable(&receiver)?;
        self.retain_closed_argument_model(&receiver, callee.span);
        let Some(layout) = self.type_info.declarations.argument_model_layouts.get(&receiver) else {
            self.check_call_args(args);
            self.errors.push(crate::diagnostics::CompileError::type_error(
                "Constructing an argument model requires a resolved callable layout".to_owned(),
                callee.span,
            ));
            return Some(ResolvedType::Unknown);
        };
        let owner = layout.canonical.clone();
        let field_order = layout.fields.clone();
        let layout_identities = layout.field_identities.clone();
        let signature = self.projected_callable_signature(callable)?;
        let ResolvedType::Function(parameters, _) = signature.as_ref() else {
            return None;
        };
        let fields = field_order
            .iter()
            .zip(parameters)
            .zip(layout_identities)
            .map(|((name, parameter), identity)| {
                (
                    name.clone(),
                    FieldInfo {
                        identity: Some(identity),
                        record_identity: incan_semantics_core::record_identity::record_member_identity(name).to_vec(),
                        record_canonical: true,
                        renamed_from: Vec::new(),
                        renamed_from_lifecycle: None,
                        default_is_empty: false,
                        ty: Self::argument_model_field_type(parameter),
                        surface_type_name: None,
                        visibility: crate::ast::Visibility::Public,
                        is_type_private: false,
                        owner: Some(owner.declaration_name.clone()),
                        has_default: parameter.has_default,
                        alias: None,
                        description: None,
                        made_private: None,
                    },
                )
            })
            .collect();

        self.type_info.record_resolved_identity(callee.span, owner.clone());
        self.check_model_or_class_constructor_call(
            &owner.declaration_name,
            "ArgumentsOf",
            &fields,
            &field_order,
            args,
            span,
        );
        Some(receiver)
    }

    /// Check construction hooks and surface constructors before contextual nominal construction.
    pub(super) fn check_declared_type_direct_call(
        &mut self,
        name: &str,
        type_info: &TypeInfo,
        call: &DirectCallSite<'_>,
    ) -> ResolvedType {
        let (callee, type_args, args, span) = (call.callee, call.type_args, call.args, call.span);
        if self.refuse_explicit_ownership_constructor(name, span) {
            self.check_call_args(args);
            return ResolvedType::Unknown;
        }
        if let Some(ret) = self.check_type_constructor_hook_call(name, type_info, type_args, args, span) {
            self.record_direct_callee_identity(name, callee.span);
            self.record_expr_type(callee.span, ResolvedType::Named(name.to_owned()));
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee.span, IdentKind::TypeName);
            return ret;
        }
        if stdlib::is_graph_constructor_type(name) && args.is_empty() {
            self.record_direct_callee_identity(name, callee.span);
            return self.check_graph_constructor_call(name, type_info, type_args, args, span);
        }
        if let Some(tid) = self.constructor_surface_type(name) {
            if !type_args.is_empty() {
                self.errors
                    .push(errors::explicit_call_site_type_args_not_supported(span));
                self.check_call_args(args);
                return ResolvedType::Unknown;
            }
            self.record_direct_callee_identity(name, callee.span);
            self.record_expr_type(callee.span, ResolvedType::Named(name.to_owned()));
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee.span, IdentKind::TypeName);
            if matches!(tid, SurfaceTypeId::Json | SurfaceTypeId::Query) {
                return self.check_json_query_constructor_call(tid, args, span);
            }
            if matches!(tid, SurfaceTypeId::Html) {
                self.record_body_ir_html_constructor(args, span);
                // The value is typed by the binding the call spells, so `Page(...)` under
                // `from std.web import Html as Page` is a `Page`, as its annotations are.
                return ResolvedType::Named(name.to_owned());
            }
            if matches!(tid, SurfaceTypeId::ValidationError) {
                return self.check_constructor(name, args, span);
            }
        }
        self.check_contextual_nominal_direct_call(name, type_info, call)
    }

    /// Bind explicit or destination-provided nominal arguments before validating fields and retaining Body IR facts.
    pub(super) fn check_contextual_nominal_direct_call(
        &mut self,
        name: &str,
        type_info: &TypeInfo,
        call: &DirectCallSite<'_>,
    ) -> ResolvedType {
        let (callee, type_args, args, span, expected_return_ty) = (
            call.callee,
            call.type_args,
            call.args,
            call.span,
            call.expected_return_ty,
        );
        let explicit_constructor_context = self.explicit_constructor_type_context(name, type_info, type_args, span);
        if !matches!(type_info, TypeInfo::Newtype(_))
            && let Some((_, type_bindings)) = &explicit_constructor_context
        {
            self.refuse_unsatisfied_nominal_type_arguments(
                name,
                type_bindings,
                TypeArgumentOrigin::Explicit,
                type_args,
                span,
            );
        }
        let constructor_context = explicit_constructor_context
            .or_else(|| self.expected_constructor_type_context(name, type_info, expected_return_ty));
        let contextual_constructor_ty = constructor_context.as_ref().map(|(ty, _)| ty.clone());
        if let TypeInfo::Model(model) = type_info
            && model
                .derives
                .iter()
                .any(|d| derives::from_str(d.as_str()) == Some(DeriveId::Validate))
        {
            self.check_call_args(args);
            self.errors
                .push(errors::validate_derive_disallows_raw_construction(name, span));
            return ResolvedType::Unknown;
        }
        if let TypeInfo::Newtype(newtype) = type_info {
            self.record_direct_callee_identity(name, callee.span);
            self.record_expr_type(callee.span, ResolvedType::Named(name.to_owned()));
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee.span, IdentKind::TypeName);
            return self.check_newtype_constructor_call(name, name, newtype, call.selected(), constructor_context);
        }
        let ctor_fields = match type_info {
            TypeInfo::Model(info) => Some((info.fields.clone(), info.field_order.clone())),
            TypeInfo::Class(info) => Some((info.fields.clone(), info.field_order.clone())),
            _ => None,
        };
        let Some((mut fields, field_order)) = ctor_fields else {
            return self.check_constructor(name, args, span);
        };
        self.record_direct_callee_identity(name, callee.span);
        if let Some((_, type_bindings)) = &constructor_context {
            for field in fields.values_mut() {
                field.ty = substitute_resolved_type(&field.ty, type_bindings);
            }
        }
        let errors_before_constructor = self.errors.len();
        let constructor_ty = self.check_model_or_class_constructor_call(name, name, &fields, &field_order, args, span);
        if self.errors.len() == errors_before_constructor {
            self.retain_body_ir_constructor_type(name, type_info, constructor_context.as_ref(), args, span);
            if constructor_context.is_none() && !self.expected_type_names_declaration(expected_return_ty, name) {
                self.refuse_open_model_construction(name, type_info, callee, args, &constructor_ty, span);
            }
        }
        self.record_expr_type(callee.span, ResolvedType::Named(name.to_owned()));
        self.type_info
            .expressions
            .ident_kinds
            .insert(callee.span, IdentKind::TypeName);
        contextual_constructor_ty.unwrap_or(constructor_ty)
    }

    /// Refuse a generic model or class construction whose fields fix fewer than all of the type's parameters, when
    /// neither a written type argument nor an expected type can fix the rest (#2762).
    ///
    /// The checked construction names each parameter its fields left open as `Unknown`. An expected type that names
    /// the declaration, such as a generic callee's parameter or an enclosing constructor's field, leaves the rest to
    /// that caller.
    fn refuse_open_model_construction(
        &mut self,
        name: &str,
        type_info: &TypeInfo,
        callee: &Spanned<Expr>,
        args: &[CallArg],
        constructed: &ResolvedType,
        span: Span,
    ) {
        let ResolvedType::Generic(_, arguments) = constructed else {
            return;
        };
        let type_params = Self::constructor_hook_owner_type_params(type_info);
        let fixed = type_params
            .iter()
            .zip(arguments)
            .filter(|(_, argument)| {
                Self::is_settled_type_argument(argument) || self.active_type_param_name(argument).is_some()
            })
            .map(|(type_param, argument)| (type_param.clone(), argument.clone()))
            .collect();
        let owner = written_expression(&callee.node).unwrap_or_else(|| name.to_owned());
        let declaration = self.type_info.resolved_identity(callee.span).cloned();
        self.refuse_undetermined_construction(OpenConstruction {
            owner: &owner,
            declaration,
            type_params,
            fixed,
            written_rest: format!("({})", written_arguments(args)),
            sources: "field",
            span,
        });
    }

    /// Validate a direct function call and attach capturing, async and related-declaration facts in diagnostic order.
    pub(super) fn check_declared_function_direct_call(
        &mut self,
        name: &str,
        func_info: &FunctionInfo,
        call: &DirectCallSite<'_>,
    ) -> ResolvedType {
        self.record_direct_callee_identity(name, call.callee.span);
        self.check_selected_function_call(name, func_info, call.selected())
    }

    /// Validate one selected function regardless of how its declaration was found.
    pub(super) fn check_selected_function_call(
        &mut self,
        name: &str,
        func_info: &FunctionInfo,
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
        let declaration = self.type_info.resolved_identity(callee_span).cloned();
        let first_error = self.errors.len();
        let result = self.validate_function_call_with_identity(
            name,
            func_info,
            type_args,
            args,
            span,
            expected_return_ty,
            declaration.clone(),
        );
        self.check_capturing_call_arguments(declaration.as_ref(), name, &func_info.params, args);
        self.retain_body_ir_async_call_target(func_info.is_async, name, span, callee_span, first_error);
        if let Some(declaration) = declaration {
            self.attach_related_declaration_to_new_errors(first_error, &declaration);
        }
        result
    }

    /// Use authoritative Rust signatures or constructible layout metadata. An accepted
    /// call through metadata retains that import's identity at the authored callee token.
    pub(super) fn check_declared_rust_direct_call(
        &mut self,
        info: &RustItemInfo,
        call: ResolvedCallSite<'_>,
    ) -> Option<ResolvedType> {
        let ResolvedCallSite {
            callee_span,
            type_args,
            args,
            span,
            expected_return_ty,
        } = call;
        let metadata = info
            .metadata
            .clone()
            .or_else(|| self.rust_item_metadata_for_path(info.path.as_str()));
        if let Some(meta) = metadata.as_ref() {
            self.observe_attached_rust_metadata(&info.path, meta);
            let origin = self.loaves.attached_rust_origin(&info.path, meta);
            if let Some(definition) = origin
                .as_deref()
                .filter(|record| record.defining_library == "incan_std_primitives")
                && let Some(sig) = compiler_owned_function_signature(definition.definition_path())
            {
                return Some(self.validate_and_record_rust_import_function_call(
                    info.path.as_str(),
                    &sig,
                    type_args,
                    args,
                    span,
                    callee_span,
                    expected_return_ty,
                ));
            }
            let errors_before = self.errors.len();
            let result = self.check_rust_metadata_direct_call(&info.path, &meta.kind, call);
            if self.errors.len() == errors_before
                && matches!(meta.kind, RustItemKind::Function(_))
                && self.type_info.rust.checked_calls.contains_key(&span)
                && let Some(callee_span) = callee_span
            {
                let identity = crate::symbols::rust_item_import_identity(info, &info.path);
                self.type_info.record_resolved_identity(callee_span, identity);
            }
            return Some(result);
        }
        None
    }

    /// Check a cached Rust item without weakening metadata completeness or emitting constructor facts on error.
    pub(super) fn check_rust_metadata_direct_call(
        &mut self,
        rust_path: &str,
        kind: &RustItemKind,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let ResolvedCallSite {
            callee_span,
            type_args,
            args,
            span,
            expected_return_ty,
        } = call;
        match kind {
            RustItemKind::Function(sig) => self.validate_and_record_rust_import_function_call(
                rust_path,
                sig,
                type_args,
                args,
                span,
                callee_span,
                expected_return_ty,
            ),
            RustItemKind::Type(type_info) => {
                if let Some(result) =
                    self.check_rust_type_constructor_call(rust_path, type_info, args, span, callee_span)
                {
                    return result;
                }
                self.check_call_args(args);
                self.errors
                    .push(errors::rust_constructor_metadata_unavailable(rust_path, span));
                ResolvedType::Unknown
            }
            RustItemKind::Unsupported { description } => {
                self.check_call_args(args);
                self.errors.push(errors::rust_item_shape_not_supported(
                    rust_path,
                    description.as_str(),
                    span,
                ));
                ResolvedType::Unknown
            }
            _ => {
                self.check_call_args(args);
                self.errors
                    .push(errors::rust_constructor_metadata_unavailable(rust_path, span));
                ResolvedType::Unknown
            }
        }
    }

    /// Check a Rust record or tuple struct built from its retained layout, as an imported name or a module member
    /// that re-exports it is called. `None` when the layout cannot be constructed from these arguments, which the
    /// caller reports. `callee_span` is the written callee's own span when the call names it apart from the call.
    pub(in crate::typechecker::check_expr) fn check_rust_type_constructor_call(
        &mut self,
        rust_path: &str,
        type_info: &RustTypeInfo,
        args: &[CallArg],
        span: Span,
        callee_span: Option<Span>,
    ) -> Option<ResolvedType> {
        if !type_info.metadata_completeness.has_constructible_layout()
            || (type_info.fields.is_empty() && (!type_info.variants.is_empty() || !args.is_empty()))
        {
            return None;
        }
        let error_count_before = self.errors.len();
        let result = if type_info.fields.iter().all(|field| field.name.is_empty()) {
            self.check_rust_tuple_struct_constructor_call(rust_path, type_info, args, span)
        } else {
            self.check_rust_named_field_constructor_call(rust_path, type_info, args, span)
        };
        if self.errors.len() == error_count_before
            && let Some(callee_span) = callee_span
        {
            self.record_expr_type(callee_span, ResolvedType::RustPath(rust_path.to_owned()));
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee_span, IdentKind::RustImport);
        }
        Some(result)
    }

    /// Preserve legacy in-scope surface aliases and constructor fallback after resolved declarations decline.
    pub(super) fn check_legacy_named_constructor_call(
        &mut self,
        name: &str,
        call: &DirectCallSite<'_>,
    ) -> Option<ResolvedType> {
        let (callee, args, span) = (call.callee, call.args, call.span);
        let in_scope = self.symbols.lookup(name).is_some();
        if in_scope && let Some(tid) = self.constructor_surface_type(name) {
            if matches!(tid, SurfaceTypeId::Json | SurfaceTypeId::Query) {
                return Some(self.check_json_query_constructor_call(tid, args, span));
            }
            if matches!(tid, SurfaceTypeId::Html) {
                self.record_body_ir_html_constructor(args, span);
                return Some(ResolvedType::Named(name.to_owned()));
            }
        }

        // Strict validated construction: `@derive(Validate)` models must be constructed via `TypeName.new(...)`.
        if let Some(TypeInfo::Model(m)) = self.lookup_type_info(name)
            && m.derives
                .iter()
                .any(|d| derives::from_str(d.as_str()) == Some(DeriveId::Validate))
        {
            // Still typecheck argument expressions for better downstream errors.
            self.check_call_args(args);
            self.errors
                .push(errors::validate_derive_disallows_raw_construction(name, span));
            return Some(ResolvedType::Unknown);
        }

        // Model/class constructor calls: validate field arguments at the Incan level.
        // NOTE: `lookup_type_info` returns a reference into `self`, so we clone the needed field map to avoid
        // borrow conflicts (we need `&mut self` for validation).
        let ctor_fields: Option<(std::collections::HashMap<String, FieldInfo>, Vec<String>)> =
            self.lookup_type_info(name).and_then(|info| match info {
                TypeInfo::Model(m) => Some((m.fields.clone(), m.field_order.clone())),
                TypeInfo::Class(c) => Some((c.fields.clone(), c.field_order.clone())),
                _ => None,
            });
        if let Some((fields, field_order)) = ctor_fields {
            let constructor_ty =
                self.check_model_or_class_constructor_call(name, name, &fields, &field_order, args, span);
            self.record_expr_type(callee.span, ResolvedType::Named(name.to_owned()));
            self.type_info
                .expressions
                .ident_kinds
                .insert(callee.span, IdentKind::TypeName);
            if in_scope && let Some(tid) = self.constructor_surface_type(name) {
                if matches!(tid, SurfaceTypeId::Json | SurfaceTypeId::Query) {
                    return Some(self.check_json_query_constructor_call(tid, args, span));
                }
                if matches!(tid, SurfaceTypeId::Html) {
                    self.record_body_ir_html_constructor(args, span);
                    return Some(ResolvedType::Named(name.to_owned()));
                }
            }
            return Some(constructor_ty);
        }
        None
    }

    /// Check decorated generic calls through the declaration's binders for explicit and inferred type arguments.
    /// Ordinary callable-value inference cannot retain the closed declaration instance required by Body IR. The
    /// resolved symbol's declaration span excludes local values shadowing a decorated declaration's name.
    pub(super) fn check_decorated_generic_direct_call(&mut self, call: &DirectCallSite<'_>) -> Option<ResolvedType> {
        let (callee, type_args, args, span, expected_return_ty) = (
            call.callee,
            call.type_args,
            call.args,
            call.span,
            call.expected_return_ty,
        );
        if let Expr::Ident(name) = &callee.node
            && let Some(symbol) = self.lookup_symbol(name)
            && let Some(binding) = self
                .type_info
                .declarations
                .decorated_function_bindings_by_span
                .get(&symbol.span)
                .cloned()
            && !binding.type_params.is_empty()
            && let ResolvedType::Function(params, ret) = binding.ty
        {
            let info = FunctionInfo {
                result_dependency: Default::default(),
                params,
                return_type: *ret,
                is_async: binding.is_async,
                type_params: binding.type_params,
                type_param_bounds: binding.type_param_bounds,
                type_param_bound_details: binding.type_param_bound_details,
                emitted_name: None,
            };
            // This branch returns before `check_expr(callee)`, so retain the declaration identity here as well.
            self.record_direct_callee_identity(name, callee.span);
            return Some(self.validate_function_call(name, &info, type_args, args, span, expected_return_ty));
        }
        None
    }

    /// Infer callable values and operator receivers after declaration-specific policies decline. Checked operands
    /// of type `Never` end evaluation before the held function can be invoked.
    pub(super) fn check_direct_value_call(&mut self, call: &DirectCallSite<'_>) -> ResolvedType {
        let (callee, type_args, args, span) = (call.callee, call.type_args, call.args, call.span);
        if !type_args.is_empty() {
            self.errors
                .push(errors::explicit_call_site_type_args_not_supported(span));
        }
        if let Some(result) = self.check_immediately_called_closure(callee, call.selected()) {
            return result;
        }
        let callee_ty = self.check_expr(callee);
        if let Some(callable) = Self::argument_model_callable(&callee_ty)
            && self.active_type_param_name(callable).is_some()
        {
            self.check_call_args(args);
            self.errors.push(crate::diagnostics::CompileError::type_error(
                "Constructing an argument model requires a resolved callable layout".to_owned(),
                callee.span,
            ));
            return ResolvedType::Unknown;
        }
        if let Some(never) = Self::never_after_operands([&callee_ty]) {
            self.check_call_args(args);
            return never;
        }

        if callee_ty.stored_callable_requires_mut()
            && !matches!(callee.node, Expr::Field(..) | Expr::Index(..) | Expr::Paren(_))
        {
            self.check_mutable_stored_invocation(callee, span);
        }
        let callee_ty = if let Some(signature) = callee_ty.stored_callable_signature() {
            signature.clone()
        } else {
            callee_ty
        };
        match callee_ty {
            ResolvedType::Function(params, ret) => {
                let mut value = callee;
                while let Expr::Paren(inner) = &value.node {
                    value = inner;
                }
                let name = match &value.node {
                    Expr::Ident(name) => name.as_str(),
                    _ => "the called value",
                };
                self.check_function_value_call(name, &params, &ret, Some(callee), call.selected())
            }
            ty if self.is_user_operator_receiver(&ty)
                && !matches!(
                    self.type_info.ident_kind(callee.span),
                    Some(IdentKind::TypeName | IdentKind::Variant | IdentKind::Trait)
                ) =>
            {
                let arg_types = self.check_call_arg_types(args);
                let first_error = self.errors.len();
                let result = self
                    .resolve_call_dunder(callee, &ty, args, &arg_types, span)
                    .unwrap_or(ResolvedType::Unknown);
                if self.errors.len() == first_error {
                    self.retain_callable_bound_input_call(callee, span);
                }
                result
            }
            ResolvedType::Named(name) => {
                self.check_call_args(args);
                match self.lookup_symbol(&name).map(|s| &s.kind) {
                    Some(SymbolKind::Type(_)) => self.constructor_result_type(&name),
                    Some(SymbolKind::Variant(info)) => ResolvedType::Named(info.enum_name.clone()),
                    _ => ResolvedType::Unknown,
                }
            }
            callee_ty => {
                self.check_call_args(args);
                self.refuse_uncallable_callee(callee, &callee_ty, span);
                ResolvedType::Unknown
            }
        }
    }

    /// Check arguments against the held function's signature. Retain the checked slots when evaluation can reach the
    /// call. An argument of type `Never` ends evaluation before binding.
    pub(in crate::typechecker::check_expr) fn check_function_value_call(
        &mut self,
        name: &str,
        params: &[CallableParam],
        result: &ResolvedType,
        expression: Option<&Spanned<Expr>>,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        self.bind_function_value_call(name, params, result, expression, call, None)
    }

    /// Validate and publish the held call's slots only when evaluation reaches the call. A directly invoked
    /// closure supplies the argument types that were already checked to infer its signature.
    fn bind_function_value_call(
        &mut self,
        name: &str,
        params: &[CallableParam],
        result: &ResolvedType,
        expression: Option<&Spanned<Expr>>,
        call: ResolvedCallSite<'_>,
        checked: Option<(Vec<ResolvedType>, usize)>,
    ) -> ResolvedType {
        let (checked_args, first_error) = match checked {
            Some((args, first_error)) => (Some(args), first_error),
            None => (None, self.errors.len()),
        };
        let async_output = result.async_callable_output();
        let result = async_output.unwrap_or(result);
        if async_output.is_some()
            && !self.is_in_await_operand(call.span)
            && self.scoped_callback_invocation != Some(call.span)
        {
            self.errors.push(crate::diagnostics::CompileError::type_error(
                format!("Async callable `{name}` must be invoked with `await`"),
                call.span,
            ));
        }
        let mut type_bindings = std::collections::HashMap::new();
        if let Some(expected) = call.expected_return_ty {
            self.infer_type_param_bindings(result, expected, &mut type_bindings);
        }
        let resolved_params = Self::substitute_callable_params(params, &type_bindings);
        let value_params = self.function_value_parameters(&resolved_params);
        let arg_types = checked_args.unwrap_or_else(|| self.check_call_arg_types_for_params(call.args, &value_params));
        if let Some(never) = Self::never_after_operands(&arg_types) {
            return never;
        }
        self.validate_callable_arg_bindings(
            "<callable>",
            &value_params,
            call.args,
            &arg_types,
            &mut type_bindings,
            call.span,
        );
        let final_params = Self::substitute_callable_params(&resolved_params, &type_bindings);
        if call.callee_span.is_some() {
            self.type_info
                .record_call_site_callable_params(call.span, &final_params);
        } else {
            // Method-call syntax has no callee expression to carry the function's signature.
            self.type_info
                .record_call_site_callable_params_exact(call.span, &final_params);
        }
        self.check_capturing_value_call_arguments(name, params, call.args);
        if self.errors.len() == first_error
            && let Some(mut called) = expression
        {
            while let Expr::Paren(inner) = &called.node {
                called = inner;
            }
            match &called.node {
                Expr::Index(..) => {
                    self.record_stored_element_call(called, call.span);
                }
                Expr::Field(receiver, _) => self.record_stored_field_call(receiver, called.span, call.span, None),
                Expr::Ident(binding) => {
                    if !self.record_stored_element_call(called, call.span) {
                        self.record_stored_result_call(binding, call.span);
                    }
                }
                _ => {}
            }
        }
        if self.errors.len() == first_error
            && let Some(callee_span) = call.callee_span
        {
            self.record_indirect_input_call(expression, callee_span, &final_params, call.span);
        }
        let output = substitute_resolved_type(result, &type_bindings);
        if async_output.is_some() && self.errors.len() == first_error {
            self.type_info
                .calls
                .body_ir_call_result_types
                .insert(call.span, ResolvedType::async_invocation(output.clone()));
        }
        output
    }

    /// Infer the parameters of an immediately called closure from its positional arguments (#3902).
    /// The checked arguments then enter the ordinary held-call binder without being checked again.
    fn check_immediately_called_closure(
        &mut self,
        callee: &Spanned<Expr>,
        call: ResolvedCallSite<'_>,
    ) -> Option<ResolvedType> {
        let mut closure = callee;
        while let Expr::Paren(inner) = &closure.node {
            closure = inner;
        }
        let Expr::Closure(params, _) = &closure.node else {
            return None;
        };
        if params.len() != call.args.len() || !call.args.iter().all(|arg| matches!(arg, CallArg::Positional(_))) {
            return None;
        }
        let first_error = self.errors.len();
        let arg_types = self.check_call_arg_types(call.args);
        let inputs = arg_types.iter().cloned().map(CallableParam::positional).collect();
        let expected = ResolvedType::Function(inputs, Box::new(ResolvedType::Unknown));
        let ResolvedType::Function(params, result) = self.check_expr_with_expected(callee, Some(&expected)) else {
            return Some(ResolvedType::Unknown);
        };
        Some(self.bind_function_value_call(
            "the called value",
            &params,
            &result,
            Some(callee),
            call,
            Some((arg_types, first_error)),
        ))
    }
}
