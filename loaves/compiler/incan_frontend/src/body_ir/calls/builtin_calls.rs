//! Checked builtin method, length, list repetition and module-qualified calls.

use super::{
    AbiV0RuntimeRequirement, BodyBuilder, BuiltinCollectionHelperId, BuiltinFnId, CallLoweringSite, CollectionTypeId,
    DeclaredSlot, DirectCallDeclaration, IdentKind, IncanCallableParamKind, IncanPrimitiveType, IncanType,
    ResolvedOperatorKind, ResolvedType, SemanticSourceTargetKind, ast, bir, collection_helpers, collections,
    fixed_elements, hir_span, legacy_enumerate_argument, slot_ordered_pair,
};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower a method-shaped explicit builtin call from the typechecker's retained builtin selection.
    ///
    /// `std.builtins.len(value)` reaches the AST as a method call, but the namespace is not a runtime receiver. The
    /// typechecker records the selected [`BuiltinFnId`] at the full call span. Consuming that closed fact here keeps
    /// the call distinct from a user-defined function or method with the same spelling and avoids evaluating the
    /// namespace as a value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_checked_builtin_method_call(
        &mut self,
        type_args: &[ast::Spanned<ast::Type>],
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        if let Some(value) = self.lower_checked_enumeration_value(args, span, scope, out) {
            return Some(value);
        }
        if let Some(value) = self.lower_checked_length_call(args, span, scope, out) {
            return Some(value);
        }
        let builtin = self.type_info.resolved_builtin_call(span)?;
        if builtin == BuiltinFnId::IsInstance {
            return None;
        }
        let call_span = hir_span(span);
        let Some(canonical) = crate::symbols::canonical_builtin_function_identity(builtin) else {
            return Some(self.unsupported_operand(
                "checked builtin call has no canonical registry identity".to_string(),
                scope,
                call_span,
                out,
            ));
        };
        let resolved_type_args = match self.call_site_type_arguments(span, type_args) {
            Ok(resolved_type_args) => resolved_type_args,
            Err(description) => {
                return Some(self.unsupported_operand(description, scope, call_span, out));
            }
        };
        let declared = self
            .type_info
            .body_ir_call_site_callable_params(span)
            .map(|params| params.iter().map(DeclaredSlot::from_checked_param).collect());
        let display_name = canonical.declaration_name.clone();
        let legacy_enumerate_argument = legacy_enumerate_argument(Some(builtin), args);
        let args = legacy_enumerate_argument.as_deref().unwrap_or(args);
        let (operands, binding) =
            match self.bind_declared_args(&format!("builtin `{display_name}`"), declared, args, scope, out) {
                Ok(bound) => bound,
                Err(description) => {
                    return Some(self.unsupported_operand(description, scope, call_span, out));
                }
            };
        let ty = self.resolve_ty(span);
        Some(self.push_call_temp(
            bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                receiver_type: None,
                trait_arguments: None,
                name: display_name,
                direct_call_id: None,
                canonical: Some(canonical),
                builtin: Some(builtin),
                type_args: resolved_type_args,
                binding,
            })),
            operands,
            ty,
            scope,
            call_span,
            false,
            out,
        ))
    }

    /// Preserve the checker's selected length hook as an ordinary method call, evaluating its receiver once.
    ///
    /// Builtin lists and strings have no user operator selection and lend their sole input to an immediate builtin
    /// call. Its loan ends before any later expression; a slice can therefore be observed without owning its elements.
    /// An imported model's hook keeps the checked canonical method identity so the SDK call collector can retain its
    /// signature. Native methods retain their exact return carrier before the ordinary explicit `int` conversion
    /// supplies len's result.
    pub(super) fn lower_checked_length_call(
        &mut self,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        if self.type_info.resolved_builtin_call(span) != Some(BuiltinFnId::Len) {
            return None;
        }
        if self.type_info.rust.checked_calls.contains_key(&span) {
            let [ast::CallArg::Positional(receiver) | ast::CallArg::Named(_, receiver)] = args else {
                return None;
            };
            let value = self.lower_checked_rust_call(Some(receiver), &[], span, scope, out)?;
            return Some(self.push_call_temp(
                bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                    name: "int".into(),
                    direct_call_id: None,
                    builtin: Some(BuiltinFnId::Int),
                    type_args: Vec::new(),
                    binding: bir::ArgumentBinding::resolved_positional(1),
                    canonical: crate::symbols::canonical_builtin_function_identity(BuiltinFnId::Int),
                    receiver_type: None,
                    trait_arguments: None,
                })),
                vec![bir::ArgumentElement::One(value)],
                IncanType::Primitive(IncanPrimitiveType::Int),
                scope,
                hir_span(span),
                true,
                out,
            ));
        }
        let Some(dispatch) = self.type_info.resolved_operator_call(span) else {
            let [ast::CallArg::Positional(receiver) | ast::CallArg::Named(_, receiver)] = args else {
                return None;
            };
            let canonical = crate::symbols::canonical_builtin_function_identity(BuiltinFnId::Len)?;
            let mut operand = self.lower_expr_to_operand(receiver, scope, out);
            if let bir::Operand::Place(read) = &mut operand
                && read.fact == bir::OwnershipFact::Clone
            {
                // This sole input is consumed by the immediate observer: no later argument can invalidate its loan.
                read.fact = bir::OwnershipFact::Borrow;
            }
            return Some(self.push_call_temp(
                bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                    name: canonical.declaration_name.clone(),
                    direct_call_id: None,
                    builtin: Some(BuiltinFnId::Len),
                    type_args: Vec::new(),
                    binding: bir::ArgumentBinding::resolved_positional(1),
                    canonical: Some(canonical),
                    receiver_type: None,
                    trait_arguments: None,
                })),
                vec![bir::ArgumentElement::One(operand)],
                self.resolve_ty(span),
                scope,
                hir_span(span),
                true,
                out,
            ));
        };
        if dispatch.kind != ResolvedOperatorKind::Len {
            return None;
        }
        let method = dispatch.method.clone();
        let [ast::CallArg::Positional(receiver) | ast::CallArg::Named(_, receiver)] = args else {
            return None;
        };
        Some(self.lower_operator_dispatch(&method, receiver, &[], self.resolve_ty(span), span, scope, out))
    }

    /// Lower `list.repeat(value, count)` as the [`bir::HelperOp::ListRepeat`] call the typechecker resolved.
    ///
    /// The receiver is the builtin `list` type surface rather than a value, so nothing is read from it. The checker
    /// records the helper's member identity on the call and marks the receiver a type name, and both are required:
    /// a local binding that shadows `list` keeps its ordinary method call. Arguments bind to the helper's `value` and
    /// `count` slots by position or name, are evaluated in written order, and are passed in slot order.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_list_repeat_call(
        &mut self,
        recv: &ast::Spanned<ast::Expr>,
        name: &str,
        type_args: &[ast::Spanned<ast::Type>],
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let helper_id = BuiltinCollectionHelperId::ListRepeat;
        let ast::Expr::Ident(receiver) = &recv.node else {
            return None;
        };
        if receiver != collection_helpers::receiver(helper_id)
            || name != collection_helpers::member(helper_id)
            || self.bindings.contains_key(receiver)
            || !matches!(self.type_info.ident_kind(recv.span), Some(IdentKind::TypeName))
        {
            return None;
        }
        let identity = crate::symbols::canonical_builtin_member_identity(
            collections::as_str(CollectionTypeId::List),
            collection_helpers::member(helper_id),
        );
        if self.type_info.resolved_identity(span) != Some(&identity) {
            return None;
        }
        let call_span = hir_span(span);
        if !type_args.is_empty() {
            let description = "list.repeat with explicit type arguments".to_string();
            return Some(self.unsupported_operand(description, scope, call_span, out));
        }
        let slots = Vec::from(["value", "count"].map(|slot| DeclaredSlot {
            name: Some(slot.to_string()),
            has_default: false,
            is_partial_preset: false,
            accepts_position: true,
            kind: IncanCallableParamKind::Normal,
            ty: IncanType::Unknown,
            is_mut: false,
            rest_element: None,
        }));
        let (operands, binding) = match self.bind_declared_args("builtin `list.repeat`", Some(slots), args, scope, out)
        {
            Ok(bound) => bound,
            Err(description) => {
                return Some(self.unsupported_operand(description, scope, call_span, out));
            }
        };
        let Some([value, count]) = slot_ordered_pair(operands, &binding) else {
            let description = "list.repeat without one value and one count".to_string();
            return Some(self.unsupported_operand(description, scope, call_span, out));
        };
        let helper = bir::HelperOp::ListRepeat;
        self.record_runtime_requirement(AbiV0RuntimeRequirement::RuntimeHelper(helper.as_str().to_string()));
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::PanicStrategy);
        self.panic_facts.push(bir::PanicFact {
            span: call_span,
            reason: bir::PanicReason::HelperMayPanic(helper),
        });
        let ty = self.resolve_ty(span);
        Some(self.push_call_temp(
            bir::Callee::Helper(helper),
            fixed_elements(vec![value, count]),
            ty,
            scope,
            call_span,
            true,
            out,
        ))
    }

    /// Lower a module-qualified function call or nominal construction using its selected declaration.
    ///
    /// A module binding is a namespace, not a value. `identity_provider.imported_path(17)` reaches the AST as a
    /// method call, but there is no receiver to read, and treating the qualifier as a place refuses at a name that
    /// never named one. The typechecker has already resolved this call to exactly one declaration; consuming that
    /// identity keeps the call on the direct path instead of re-deriving a target from the two spellings the source
    /// happens to join with a dot. The receiver's own identity decides whether this applies, so a local variable
    /// that happens to share a module's name still lowers as an ordinary method call.
    ///
    /// A selected nominal owner constructs an aggregate instead of invoking a function. Its checked field slots, or
    /// a complete set of checked field identities matching that owner's retained layout, determine the binding.
    /// Missing layout or identity evidence remains an explicit refusal.
    /// Validated async targets retain an owned future between construction and await rather than copying their
    /// eventual-output type; the private checker fact supplies that distinction.
    ///
    /// Returns `None` when the receiver is not a module, leaving every other receiver shape untouched.
    pub(super) fn lower_module_qualified_call(
        &mut self,
        recv: &ast::Spanned<ast::Expr>,
        name: &str,
        callee_span: ast::Span,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let (type_args, args, span, scope, hir_span_value) =
            (call.type_args, call.args, call.span, call.scope, call.hir_span);
        if !self.is_module_namespace_span(recv.span) {
            return None;
        }

        // Without the call's own resolved identity there is no target: the module qualifier names where to look,
        // not what was found. Refusing here rather than falling through to the method path reports the construct
        // the source actually wrote.
        let Some(canonical) = self.type_info.resolved_identity(callee_span).cloned() else {
            return Some(self.unsupported_operand(
                format!("module-qualified call `{name}` without a resolved canonical declaration"),
                scope,
                hir_span_value,
                out,
            ));
        };
        if canonical.kind == SemanticSourceTargetKind::Static {
            return Some(self.lower_qualified_static_callable(canonical, callee_span, call, out));
        }
        if matches!(
            canonical.kind,
            SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
        ) {
            if self.type_info.body_ir_constructor_field_binding(span).is_some() {
                return Some(self.lower_nominal_construction(name, args, span, callee_span, scope, out));
            }
            let Some(slots) = self.supplied_module_constructor_slots(&canonical, args) else {
                return Some(self.unsupported_operand(
                    format!("module-qualified construction of `{name}` without a checked canonical field binding"),
                    scope,
                    hir_span_value,
                    out,
                ));
            };
            return Some(self.lower_nominal_construction_with_slots(
                name,
                args,
                span,
                callee_span,
                scope,
                out,
                (slots.len(), &slots),
            ));
        }
        let resolved_type_args = match self.call_site_type_arguments(span, type_args) {
            Ok(resolved_type_args) => resolved_type_args,
            Err(description) => {
                return Some(self.unsupported_operand(description, scope, hir_span_value, out));
            }
        };
        let declaration = DirectCallDeclaration {
            is_async: self.checked_module_async_call(&canonical, span),
            slots: self
                .type_info
                .body_ir_call_site_callable_params(span)
                .map(|params| params.iter().map(DeclaredSlot::from_checked_param).collect()),
            direct_call_id: None,
            builtin: None,
            canonical: Some(canonical),
        };
        Some(self.lower_selected_named_call(
            callee_span,
            name.to_owned(),
            resolved_type_args,
            declaration,
            false,
            call,
            out,
        ))
    }

    /// Read the same canonical static cell a by-name import reads, then invoke its function value.
    fn lower_qualified_static_callable(
        &mut self,
        identity: super::CanonicalSymbolId,
        callee_span: ast::Span,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let Some(value) = self.lower_held_call_with_never_argument(call, out, |builder, out| {
            // The call's result is Never, so only the owning declaration can supply the storage signature.
            let Some(global) = builder
                .global_place(identity.clone(), IncanType::Unknown)
                .filter(|storage| matches!(&storage.ty, IncanType::Function { .. }))
            else {
                builder.unsupported_operand(
                    "static callable without retained storage".into(),
                    call.scope,
                    call.hir_span,
                    out,
                );
                return;
            };
            let ty = global.ty.clone();
            let value = builder.source_place_operand(bir::Place::from_global(global), &ty, hir_span(callee_span));
            builder.push_assign_temp(bir::Rvalue::Use(value), ty, call.scope, hir_span(callee_span), out);
        }) {
            return value;
        }
        let Some(params) = self.type_info.body_ir_call_site_callable_params(call.span) else {
            return self.unsupported_operand(
                "static callable without a checked signature".into(),
                call.scope,
                call.hir_span,
                out,
            );
        };
        let Some(result) = self.type_info.expr_type(call.span) else {
            return self.unsupported_operand(
                "static callable without a checked result".into(),
                call.scope,
                call.hir_span,
                out,
            );
        };
        let ty = self.checked_type(&ResolvedType::Function(params.to_vec(), Box::new(result.clone())));
        self.lower_materialized_callable_call(ty, callee_span, call, out, move |builder, ty, out| {
            let Some(global) = builder.global_place(identity, ty.clone()) else {
                return builder.unsupported_operand(
                    "static callable without retained storage".into(),
                    call.scope,
                    call.hir_span,
                    out,
                );
            };
            builder.source_place_operand(bir::Place::from_global(global), ty, hir_span(callee_span))
        })
    }

    /// The checked result type of the method call at `span`.
    pub(in crate::body_ir) fn method_call_result_type(&self, span: ast::Span) -> IncanType {
        self.resolve_ty(span)
    }
}
