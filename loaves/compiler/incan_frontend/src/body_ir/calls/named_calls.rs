//! Call lowering entry points and named, intrinsic, local-callable and declared calls, and display arguments.

use crate::typechecker::CheckedCallTarget;

use super::{
    AbiV0RuntimeRequirement, BodyBuilder, BoundNamedCall, BuiltinFnId, CallLoweringSite, CollectionTypeId,
    DeclaredSlot, DirectCallDeclaration, IncanCallableParamKind, IncanPrimitiveType, IncanType, ResolvedOperatorKind,
    SemanticSourceTargetKind, ast, bir, fixed_elements, hir_span, legacy_enumerate_argument, result_type_parts,
};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower a call to a held callable value, a nominal construction, or a direct named function.
    ///
    /// A bare identifier that resolves to one of this body's locals is deliberately a
    /// [`bir::CallableTarget::Local`] call: it carries the local read's ownership fact, so a closure's lexical
    /// environment is not lost by pretending the identifier were a declaration. Its callable signature also
    /// enforces the stored value's fixed callable contract before any call arguments are lowered. An identifier the
    /// typechecker resolved to a `model`/`class` construction lowers to a constructor aggregate instead of a call
    /// (see [`Self::lower_nominal_construction`]) -- construction is not invocation, and representing it as a call
    /// would invite a consumer to execute it as one. A canonical static identity selects a read of its value;
    /// a function declaration selects a direct [`bir::Callee::Function`] call.
    ///
    /// Every one of those paths binds its arguments through the same [`plan_declared_args`] planner and records the
    /// result as a [`bir::ArgumentBinding`], so named, out-of-order, and defaulted spellings resolve identically
    /// regardless of how the callee was reached. A direct call whose signature the typechecker did not resolve
    /// (notably a builtin) still lowers its arguments faithfully, recording
    /// [`bir::ArgumentBinding::UnresolvedPositional`], and refuses only a named spelling it cannot bind without one.
    /// Argument spreads lower as [`bir::ArgumentElement::Spread`] elements, since a spread has no declared slot to
    /// bind to by construction. A checked callable expression is evaluated into a local target before its arguments;
    /// missing signatures and unretained type applications remain explicit unsupported forms.
    pub(in crate::body_ir) fn lower_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        type_args: &[ast::Spanned<ast::Type>],
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let Some(attributes) = self.lower_restriction_arguments(args, span, scope, out) {
            return self.push_call_temp(
                bir::Callee::Helper(bir::HelperOp::BuildRestriction),
                attributes,
                self.resolve_ty(span),
                scope,
                hir_span(span),
                false,
                out,
            );
        }
        let (callee, type_args) = match self.type_info.checked_call_target(callee) {
            CheckedCallTarget::Direct(callee) => (callee, type_args),
            CheckedCallTarget::Indexed(callee) => (callee, &[][..]),
            CheckedCallTarget::Method(receiver, name) => {
                return self.lower_method_call(receiver, name, type_args, args, span, scope, out);
            }
        };
        let call = CallLoweringSite {
            type_args,
            args,
            span,
            scope,
            hir_span: hir_span(span),
        };
        if let Some(value) = self.lower_known_direct_call(callee, &call, out) {
            return value;
        }
        self.settle_open_call_arguments(span, args);
        if let ast::Expr::Ident(name) = &callee.node {
            return self.lower_named_call(callee, name.clone(), &call, out);
        }
        if let Some(dispatch) = self.type_info.resolved_operator_call(span)
            && dispatch.kind.is_callable()
        {
            return self.lower_call_operator_value(
                callee,
                "callable expression",
                dispatch.method.clone(),
                Vec::new(),
                &call,
                out,
            );
        }
        if let ast::Expr::Field(base, name) = &callee.node
            && let Some(value) = self.lower_module_qualified_call(base, name, callee.span, &call, out)
        {
            return value;
        }
        self.lower_evaluated_callable_call(callee, &call, out)
    }

    /// Project the same checked declaration and evaluated scope operands for both forms of restriction.
    pub(in crate::body_ir) fn lower_restriction_arguments(
        &mut self,
        arguments: &[ast::CallArg],
        checked_at: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<Vec<bir::ArgumentElement>> {
        let declaration = self.type_info.expressions.restriction_declarations.get(&checked_at)?;
        let mut attributes = vec![bir::Operand::Constant(bir::Constant::Str(declaration.clone()))];
        for argument in arguments.iter().skip(1) {
            if let ast::CallArg::Named(name, value) = argument {
                attributes.push(bir::Operand::Constant(bir::Constant::Str(name.node.clone())));
                attributes.push(self.lower_expr_to_operand(value, scope, out));
            }
        }
        Some(attributes.into_iter().map(bir::ArgumentElement::One).collect())
    }

    /// Evaluate the held function and arguments in source order up to the argument that cannot return. The checked
    /// `Never` result needs no argument binding or indirect call because execution cannot reach either operation.
    pub(super) fn lower_held_call_with_never_argument(
        &mut self,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
        evaluate_callee: impl FnOnce(&mut Self, &mut Vec<bir::Statement>),
    ) -> Option<bir::Operand> {
        if !matches!(self.resolve_ty(call.span), IncanType::Never) {
            return None;
        }
        let mut arguments = call.args.iter().map(|arg| match arg {
            ast::CallArg::Positional(expr)
            | ast::CallArg::Named(_, expr)
            | ast::CallArg::PositionalUnpack(expr)
            | ast::CallArg::KeywordUnpack(expr) => expr,
        });
        let never = arguments
            .clone()
            .position(|arg| matches!(self.resolve_ty(arg.span), IncanType::Never))?;
        evaluate_callee(self, out);
        for expression in arguments.by_ref().take(never) {
            self.lower_unconsumed_call_operand(expression, call.scope, out);
        }
        arguments
            .next()
            .map(|arg| self.lower_expr_to_operand(arg, call.scope, out))
    }

    /// Complete a call operand's evaluation when a later operand diverges. A deferred place read can initialize
    /// global storage or check a projection, so it must run even though the call cannot use its value.
    pub(super) fn lower_unconsumed_call_operand(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        let value = self.lower_expr_to_operand(expression, scope, out);
        if let bir::Operand::Place(read) = &value
            && (read.place.global().is_some() || !read.place.projection.is_empty())
        {
            self.push_assign_temp(
                bir::Rvalue::Use(value),
                self.resolve_ty(expression.span),
                scope,
                hir_span(expression.span),
                out,
            );
        }
    }

    /// Lower compiler-retained direct-call forms before open argument settlement and ordinary name dispatch.
    pub(super) fn lower_known_direct_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let (type_args, args, span, scope) = (call.type_args, call.args, call.span, call.scope);
        if let Some(value) = self.lower_diverging_error_helper(callee, type_args, args, span, scope, out) {
            return Some(value);
        }
        if let Some(owner) = self.type_info.body_ir_native_constructor_identity(span)
            && incan_semantics_core::body_ir::native_nominal_item(owner)
                .is_some_and(|path| self.type_info.rust.checked_layouts.contains_key(&path))
        {
            let name = owner.declaration_name.clone();
            return Some(self.lower_nominal_construction(&name, args, span, callee.span, scope, out));
        }
        if let Some(value) = self.lower_checked_rust_call(None, args, span, scope, out) {
            return Some(value);
        }
        if let Some(value) = self.lower_testing_raises_call(callee, type_args, args, span, scope, out) {
            return Some(value);
        }
        if let Some(value) = self.lower_type_field_count(type_args, args, span, scope, out) {
            return Some(value);
        }
        if let Some(value) = self.lower_checked_enumeration_value(args, span, scope, out) {
            return Some(value);
        }
        if let Some(value) = self.lower_checked_length_call(args, span, scope, out) {
            return Some(value);
        }
        if let Some(error) = self.lower_validation_error_construction(callee, type_args, args, span, scope, out) {
            return Some(error);
        }
        if self.type_info.resolved_builtin_call(span) == Some(BuiltinFnId::IsInstance) {
            return Some(self.lower_checked_isinstance_call(type_args, args, span, scope, out));
        }
        None
    }

    /// Lower checked List, Set and Dict conversion or empty construction without guessing from the written name.
    pub(super) fn lower_checked_collection_call(
        &mut self,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let (type_args, args, span, scope) = (call.type_args, call.args, call.span, call.scope);
        if type_args.is_empty()
            && let [ast::CallArg::Positional(source)] = args
        {
            match self.type_info.resolved_collection_constructor(span) {
                Some(CollectionTypeId::Set) => {
                    return Some(self.lower_set_constructor_source(source, span, scope, out));
                }
                Some(CollectionTypeId::List) => {
                    return Some(self.lower_list_constructor_source(source, span, scope, out));
                }
                Some(CollectionTypeId::Dict) => {
                    return Some(self.lower_dict_constructor_source(source, span, scope, out));
                }
                _ => {}
            }
        }
        if args.is_empty()
            && type_args.is_empty()
            && let Some(constructor) = self.type_info.resolved_collection_constructor(span)
        {
            match constructor {
                CollectionTypeId::List => {
                    return Some(self.lower_aggregate(bir::AggregateKind::List, &[], span, scope, out));
                }
                CollectionTypeId::Set => {
                    return Some(self.lower_aggregate(bir::AggregateKind::Set, &[], span, scope, out));
                }
                CollectionTypeId::Dict => return Some(self.lower_dict(&[], span, scope, out)),
                _ => {}
            }
        }
        None
    }

    /// Lower a checked identifier call after compiler-known forms and argument settlement have completed.
    pub(super) fn lower_named_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: String,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (args, span, scope) = (call.args, call.span, call.scope);
        if let Some(value) = self.lower_checked_collection_call(call, out) {
            return value;
        }

        // A recorded constructor field binding is the typechecker's own statement that this spelling constructs a
        // nominal value, which is what distinguishes `P(x=1)` from a call to a function that happens to be named
        // `P`. A construction may carry call-site type arguments (`Box[int]()` is accepted), but the typechecker
        // records no monomorphization for them, and the constructed value's own type already carries the resolved
        // arguments -- so this deliberately does not duplicate them on the constructor target rather than claiming
        // construction cannot be generic.
        if self.type_info.body_ir_constructor_field_binding(span).is_some() {
            return self.lower_nominal_construction(&name, args, span, callee.span, scope, out);
        }
        if let Some(value) = self.lower_intrinsic_named_call(callee, &name, call, out) {
            return value;
        }
        self.lower_resolved_named_call(callee, name, call, out)
    }

    /// Lower intrinsic Result and Option payloads; same-spelled source declarations retain ordinary call dispatch.
    /// A diverging payload is evaluated without constructing a carrier that execution can never reach.
    pub(super) fn lower_intrinsic_named_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: &str,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let (type_args, args, span, scope, hir_span_value) =
            (call.type_args, call.args, call.span, call.scope, call.hir_span);
        // `Ok` and `Err` are intrinsic Result constructors, not ordinary direct calls. Retain that checked
        // distinction explicitly: a same-spelled source binding (a local callable, local function, or imported
        // target) must remain on the normal call path and refuse unless its own direct callable facts are available.
        // The direct runtime never resolves a constructor name dynamically.
        if type_args.is_empty()
            && let Some(kind) = self.intrinsic_result_constructor(callee, span)
        {
            let result_ty = self.resolve_ty(span);
            if matches!(result_ty, IncanType::Never)
                && let Some(value) = self.lower_held_call_with_never_argument(call, out, |_, _| {})
            {
                return Some(value);
            }
            let Some((ok_type, error_type)) = result_type_parts(&result_ty) else {
                return Some(self.unsupported_operand(
                    format!("intrinsic Result constructor `{name}` without a resolved Result carrier"),
                    scope,
                    hir_span_value,
                    out,
                ));
            };
            let [ast::CallArg::Positional(payload)] = args else {
                return Some(self.unsupported_operand(
                    format!("intrinsic Result constructor `{name}` requires one positional payload"),
                    scope,
                    hir_span_value,
                    out,
                ));
            };
            let operand = self.lower_expr_to_operand(payload, scope, out);
            // A Result owns its payload, so a generic or nominal field follows the same clone boundary as a value
            // argument.
            let payload = self.owned_parameter_operand(payload, operand);
            let recorded = self
                .type_info
                .expressions
                .expression_type_identities
                .get(&span)
                .map(|identities| identities.to_map())
                .unwrap_or_default();
            // A side its destination settled can name leaves the checker's own constructor type does not.
            let canonical_types = if self.settled_types.contains_key(&span) {
                self.settled_result_identities(&result_ty, &recorded)
            } else {
                recorded
            };
            return Some(self.push_assign_temp(
                bir::Rvalue::ResultVariant(bir::ResultVariant {
                    kind,
                    payload,
                    ok_type: ok_type.clone(),
                    error_type: error_type.clone(),
                    canonical_types,
                }),
                result_ty,
                scope,
                hir_span_value,
                out,
            ));
        }

        if self.intrinsic_option_constructor(callee) && type_args.is_empty() {
            let option_ty = self.resolve_ty(span);
            if matches!(option_ty, IncanType::Never)
                && let Some(value) = self.lower_held_call_with_never_argument(call, out, |_, _| {})
            {
                return Some(value);
            }
            if matches!(option_ty.collection_arguments(CollectionTypeId::Option), Some([_]))
                && let [ast::CallArg::Positional(payload)] = args
            {
                let payload = self.lower_expr_to_operand(payload, scope, out);
                return Some(self.push_assign_temp(
                    bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, fixed_elements(vec![payload])),
                    option_ty,
                    scope,
                    hir_span_value,
                    out,
                ));
            }
        }
        None
    }

    /// Select an operator, callable value, or named declaration using the checker's retained call facts.
    pub(super) fn lower_resolved_named_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: String,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (type_args, span, scope, hir_span_value) = (call.type_args, call.span, call.scope, call.hir_span);
        let resolved_type_args = match self.call_site_type_arguments(span, type_args) {
            Ok(resolved_type_args) => resolved_type_args,
            Err(description) => {
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };

        // A selected `__call__` uses the ordinary method receiver and its checked argument slots.
        if let Some(dispatch) = self.type_info.resolved_operator_call(span)
            && dispatch.kind.is_callable()
        {
            return self.lower_call_operator_value(
                callee,
                &name,
                dispatch.method.clone(),
                resolved_type_args,
                call,
                out,
            );
        }
        if let Some(place) = self.checked_callable_alias(callee) {
            return self.lower_alias_callable_call(callee, place, call, out);
        }
        if let Some(&local) = self.bindings.get(&name) {
            return self.lower_local_callable_value(callee, &name, local, call, out);
        }
        if self
            .type_info
            .resolved_identity(callee.span)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Static)
        {
            return self.lower_evaluated_callable_call(callee, call, out);
        }
        self.lower_declared_named_call(callee, name, resolved_type_args, call, out)
    }

    /// Borrow the checked call-dunder receiver before binding arguments to its retained method slots.
    pub(super) fn lower_call_operator_value(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: &str,
        method: String,
        resolved_type_args: Vec<IncanType>,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let receiver = self.lower_expr_to_place(callee, call.scope, out);
        self.lower_call_operator_place(receiver, name, method, resolved_type_args, call, out)
    }

    /// Invoke an already selected call hook on the receiver place, including a projected callable field.
    fn lower_call_operator_place(
        &mut self,
        receiver_place: bir::Place,
        name: &str,
        method: String,
        resolved_type_args: Vec<IncanType>,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (args, span, scope, hir_span_value) = (call.args, call.span, call.scope, call.hir_span);
        let (fact, last_use) = match self.type_info.resolved_operator_call(span).map(|call| call.kind) {
            Some(ResolvedOperatorKind::ConsumingCall) => (bir::OwnershipFact::Move, true),
            Some(ResolvedOperatorKind::MutableCall) => (bir::OwnershipFact::MutBorrow, false),
            _ => (bir::OwnershipFact::Borrow, false),
        };
        let receiver = bir::Operand::place(receiver_place, fact, last_use);
        let declared: Option<Vec<DeclaredSlot>> = self
            .type_info
            .body_ir_call_site_callable_params(span)
            .map(|params| params.iter().map(DeclaredSlot::from_checked_param).collect());
        let explicit = self.bind_held_input_args(args, span, scope, out);
        let (mut operands, binding) = match explicit
            .unwrap_or_else(|| self.bind_declared_args(&format!("`{method}` of `{name}`"), declared, args, scope, out))
        {
            Ok(bound) => bound,
            Err(description) => {
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };
        let mut call_args = Vec::with_capacity(operands.len() + 1);
        call_args.push(bir::ArgumentElement::One(receiver));
        call_args.append(&mut operands);
        let ty = self.resolve_ty(span);
        self.push_call_temp(
            bir::Callee::Method(bir::MethodTarget {
                native_trait_delegation: None,
                name: method,
                intrinsic_carrier: None,
                operation: None,
                loaf_trait: None,
                trait_arguments: self
                    .checked_trait_arguments(self.type_info.resolved_method_call(span).map(|call| &call.dispatch)),
                canonical: self.type_info.resolved_identity(span).cloned(),
                type_args: resolved_type_args,
                binding,
            }),
            call_args,
            ty,
            scope,
            hir_span_value,
            false,
            out,
        )
    }

    /// Read a proven live local callable and its ownership fact before lowering its declared arguments.
    pub(super) fn lower_local_callable_value(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: &str,
        local: bir::LocalId,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let Some(value) = self.lower_held_call_with_never_argument(call, out, |builder, out| {
            builder.lower_unconsumed_call_operand(callee, call.scope, out);
        }) {
            return value;
        }
        let (args, span, scope, hir_span_value) = (call.args, call.span, call.scope, call.hir_span);
        let checked = self.resolve_ty(callee.span);
        let storage = &self.locals[local.index()].ty;
        let local_ty = if storage.union_members().is_some() {
            checked.clone()
        } else {
            storage.clone()
        };
        // RFC 164: a borrowed Callable is called as the Callable it lends.
        let lent = match &local_ty {
            IncanType::Ref(inner) => inner.as_ref(),
            owned => owned,
        };
        let IncanType::Function { params, .. } = lent.callable_view_signature() else {
            return self.unsupported_operand(
                format!("call to non-callable local `{name}`"),
                scope,
                hir_span_value,
                out,
            );
        };
        let slots: Vec<DeclaredSlot> =
            super::super::args::held_slots(params, self.type_info.body_ir_call_site_callable_params(span));

        // Source evaluation observes the callable before its arguments. Preserve the checked target place and its
        // read candidate so liveness can settle its ownership together with the argument reads.
        let mut place = bir::Place::from_local(local);
        super::carrier_projection::retain_checked_narrowing(&mut place, &self.locals[local.index()].ty, &checked);
        let (mut fact, last_use) = self.ownership_fact_for_place(&place, &self.locals[local.index()].ty.clone());
        if local_ty.stored_callable_requires_mut() {
            fact = bir::OwnershipFact::MutBorrow;
        }
        let target = self.type_info.resolved_identity(callee.span).cloned();
        let explicit = self.bind_explicit_input_args(target.as_ref(), args, span, scope, out);
        let (mut operands, binding) = match explicit.unwrap_or_else(|| {
            self.bind_declared_args(&format!("local callable `{name}`"), Some(slots), args, scope, out)
        }) {
            Ok(bound) => bound,
            Err(description) => {
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };
        let shared = params
            .iter()
            .enumerate()
            .filter_map(|(index, parameter)| matches!(parameter.ty, IncanType::Ref(_)).then_some(index))
            .collect::<Vec<_>>();
        self.share_argument_slots(&mut operands, &binding, &shared);
        let callee = bir::Callee::Function(bir::CallableTarget::Local(bir::LocalCallableTarget {
            operand: bir::PlaceOperand { place, fact, last_use },
            binding,
        }));
        let ty = self.resolve_ty(span);
        self.push_call_temp(callee, operands, ty, scope, hir_span_value, false, out)
    }

    /// Resolve the checked declaration and its factory/provider contract before binding a named call.
    pub(super) fn lower_declared_named_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        name: String,
        resolved_type_args: Vec<IncanType>,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (span, scope, hir_span_value) = (call.span, call.scope, call.hir_span);
        // A selected static constructor executes its checked method. Only an ordinary nominal construction without
        // a field binding was declined by the checker and must refuse before generic call lowering.
        let factory = self.checked_nominal_factory_declaration(callee.span, span).is_some();
        if !factory
            && (self.type_info.declarations.class_layouts.contains_key(&name)
                || self.type_info.declarations.model_field_visibilities.contains_key(&name))
        {
            return self.unsupported_operand(
                format!("construction of `{name}` with an unresolved field layout"),
                scope,
                hir_span_value,
                out,
            );
        }

        let declaration = match self.declared_slots_for_direct_call(&name, callee.span, span) {
            Ok(declaration) => declaration,
            Err(description) => {
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };

        self.lower_selected_named_call(callee.span, name, resolved_type_args, declaration, factory, call, out)
    }

    /// Bind and emit a selected source function once its declaration and factory contract have been established.
    pub(super) fn lower_selected_named_call(
        &mut self,
        callee_span: ast::Span,
        name: String,
        resolved_type_args: Vec<IncanType>,
        declaration: DirectCallDeclaration,
        factory: bool,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (args, span, scope, hir_span_value) = (call.args, call.span, call.scope, call.hir_span);
        // A provider operation is selected by the canonical identity this call already resolved to, never by the
        // spelling written here (#1213). The lookup therefore sits after resolution rather than in place of it, and
        // a callee with no proven identity finds nothing rather than being guessed at by name.
        if let Some(operation) = declaration.canonical.clone()
            && let Some(record) = self.provider_operation_record(&operation)
        {
            if !resolved_type_args.is_empty() || declaration.is_async {
                return self.unsupported_operand(
                    format!("provider operation `{name}` requires a concrete synchronous function"),
                    scope,
                    hir_span_value,
                    out,
                );
            }
            return self.lower_provider_operation(&name, &operation, record, declaration, args, span, scope, out);
        }

        let is_async = declaration.is_async;
        if let Some(identity) = &declaration.canonical {
            self.settle_declared_enum_arguments(identity, args);
        }
        let shared_receiver = declaration.canonical.as_ref().is_some_and(|identity| {
            incan_semantics_core::canonical_module_identity(identity).as_deref() == Some(self.module_identity)
                && self
                    .type_info
                    .declarations
                    .method_decorator_receiver_slots
                    .get(&identity.declaration_span)
                    .is_some_and(|slot| {
                        !slot.mutable && slot.role == crate::typechecker::MethodDecoratorReceiverRole::Replacement
                    })
        });
        let legacy_enumerate_argument = legacy_enumerate_argument(declaration.builtin, args);
        let args = legacy_enumerate_argument.as_deref().unwrap_or(args);
        // Constructor syntax writes owner arguments; only the checker's method binders belong on the callee.
        let resolved_type_args = if factory {
            self.checked_factory_method_type_arguments(span)
        } else {
            resolved_type_args
        };
        let sdk_factory = factory
            && self
                .type_info
                .resolved_identity(callee_span)
                .is_some_and(super::is_loaf_identity);
        let bound = if let Some(walked) = self.walked_ordering_source(declaration.builtin, args, span, scope, out) {
            Ok(walked)
        } else if let Some(explicit) =
            self.bind_explicit_input_args(declaration.canonical.as_ref(), args, span, scope, out)
        {
            explicit
        } else if sdk_factory {
            self.bind_sdk_factory_args(&format!("function `{name}`"), declaration.slots, args, scope, out)
        } else if factory {
            self.bind_checked_factory_args(&format!("function `{name}`"), declaration.slots, args, scope, out)
        } else {
            self.bind_declared_args_with_order(
                &format!("function `{name}`"),
                declaration.slots,
                args,
                scope,
                out,
                true,
                Some(span),
            )
        };
        let (mut operands, binding) = match bound {
            Ok(bound) => bound,
            Err(description) => {
                if factory {
                    return self.unsupported_typed_operand(
                        description,
                        self.resolve_ty(span),
                        scope,
                        hir_span_value,
                        out,
                    );
                }
                return self.unsupported_operand(description, scope, hir_span_value, out);
            }
        };
        self.display_selected_arguments(args, &mut operands, scope, out);
        if declaration.builtin == Some(BuiltinFnId::Print) {
            self.display_type_parameter_arguments(args, &mut operands, scope, out);
        }
        if shared_receiver {
            self.share_argument_slots(&mut operands, &binding, &[0]);
        }
        self.finish_named_call(
            callee_span,
            call,
            BoundNamedCall {
                name,
                canonical: declaration.canonical,
                direct_call_id: declaration.direct_call_id,
                builtin: declaration.builtin,
                type_args: resolved_type_args,
                binding,
                arguments: operands,
                is_async,
            },
            out,
        )
    }

    /// The argument of `sorted`, `min` or `max` over a source that is not a list: the list of the items a `for` loop
    /// over it walks, collected through the loop `list(source)` lowers to, bound to the builtin's one parameter.
    ///
    /// The checker types these builtins from the items a `for` loop over the source yields, so a set, a dictionary (its
    /// keys), a frozen set or dictionary, a generator or a range reaches the builtin as that list. A list or a frozen
    /// list is read in place, and any other call returns `None` for the ordinary binding.
    fn walked_ordering_source(
        &mut self,
        builtin: Option<BuiltinFnId>,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<(Vec<bir::ArgumentElement>, bir::ArgumentBinding)> {
        let builtin = builtin?;
        if !matches!(builtin, BuiltinFnId::Sorted | BuiltinFnId::Min | BuiltinFnId::Max) {
            return None;
        }
        let [ast::CallArg::Positional(source)] = args else {
            return None;
        };
        let mut walked = self.resolve_ty(source.span);
        while let IncanType::Ref(inner) | IncanType::RefMut(inner) = walked {
            walked = *inner;
        }
        if matches!(
            walked.collection(),
            Some((CollectionTypeId::List | CollectionTypeId::FrozenList, _))
        ) {
            return None;
        }
        let result = self.resolve_ty(span);
        let item = match builtin {
            BuiltinFnId::Sorted => result.collection_arguments(CollectionTypeId::List)?.first()?.clone(),
            _ => result,
        };
        let list = IncanType::builtin_collection(CollectionTypeId::List, vec![item]);
        let collected = self.lower_collecting_into(CollectionTypeId::List, list, source, span, scope, out);
        Some((
            fixed_elements(vec![collected]),
            bir::ArgumentBinding::resolved_positional(1),
        ))
    }

    /// Refine a bound call's checked result without overriding a provenance refusal, then retain its exact named
    /// target.
    pub(super) fn finish_named_call(
        &mut self,
        callee_span: ast::Span,
        call: &CallLoweringSite<'_>,
        bound: BoundNamedCall,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let (span, scope, hir_span_value) = (call.span, call.scope, call.hir_span);
        // The checked expression type is the eventual output for immediately awaited source calls. Body IR
        // represents construction and awaiting separately, so their intervening local must own the future.
        let checked_return = self.resolve_ty(span);
        // A published signature may refine an open carrier, but it cannot override a checked provenance refusal.
        let returned = if matches!(checked_return, IncanType::Unsupported(_)) {
            checked_return
        } else {
            bound
                .canonical
                .as_ref()
                .and_then(|identity| self.published_callable_return(identity))
                .filter(|ty| **ty != IncanType::Unknown)
                .cloned()
                .unwrap_or(checked_return)
        };
        let mut ty = if bound.is_async {
            IncanType::Generic {
                base: "Awaitable".to_string(),
                args: vec![returned],
            }
        } else {
            returned
        };
        let target = bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
            receiver_type: self.checked_nominal_factory_owner(callee_span, span),
            trait_arguments: None,
            name: bound.name,
            direct_call_id: bound.direct_call_id,
            canonical: bound.canonical,
            builtin: bound.builtin,
            type_args: bound.type_args,
            binding: bound.binding,
        }));
        // A call returning a view of a parameter's place runs for its effects and continues on the substituted place;
        // a call carrying one holds its carrier, as a method call's does.
        if let Some(view) = self.view_call_place(span, None, &bound.arguments) {
            return match view {
                Ok((place, access)) if bound.is_async => {
                    self.awaited_view_places.insert(span, (place, access));
                    match super::returned_views::async_reference_carrier(ty, access) {
                        Ok(ty) => self.push_call_temp(target, bound.arguments, ty, scope, hir_span_value, false, out),
                        Err(description) => self.unsupported_operand(description, scope, hir_span_value, out),
                    }
                }
                Ok((place, access)) => self.push_view_call(target, bound.arguments, place, access, hir_span_value, out),
                Err(description) => self.unsupported_operand(description, scope, hir_span_value, out),
            };
        }
        match self.carried_view_place(span, None, &bound.arguments) {
            Some(Ok((place, access, payload))) => {
                self.carried_view_places.insert(span, (place, access, payload));
                ty = super::returned_views::reference_carrier(ty, access, payload);
            }
            Some(Err(description)) => return self.unsupported_operand(description, scope, hir_span_value, out),
            None => {}
        }
        let aggregate_source = self.aggregate_view_temporary_source(span, None, &bound.arguments);
        if let Some((access, _, _, component)) = self.type_info.selected_aggregate_view(span) {
            if bound.is_async {
                return self.unsupported_operand(
                    "async aggregate returned views need retained future component facts".into(),
                    scope,
                    hir_span_value,
                    out,
                );
            }
            ty = super::returned_views::reference_authored_component(ty, access, &component);
        }
        let result = self.push_call_temp(target, bound.arguments, ty, scope, hir_span_value, false, out);
        self.record_aggregate_view_temporary_dependencies(&result, aggregate_source);
        result
    }

    /// Replace only operands whose source display method was already selected by the accepting checker.
    pub(super) fn display_selected_arguments(
        &mut self,
        args: &[ast::CallArg],
        operands: &mut [bir::ArgumentElement],
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        if args.len() != operands.len() {
            return;
        }
        for (argument, element) in args.iter().zip(operands) {
            let ast::CallArg::Positional(expression) = argument else {
                continue;
            };
            let bir::ArgumentElement::One(operand) = element else {
                continue;
            };
            *operand = self.lower_selected_display_operand(expression.span, operand.clone(), scope, out);
        }
    }

    /// Emit the exact checked string method as an ordinary call, borrowing the evaluated receiver once and retaining
    /// its field projection.
    pub(in crate::body_ir) fn lower_selected_display_operand(
        &mut self,
        span: ast::Span,
        operand: bir::Operand,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let Some(canonical) = self.type_info.calls.source_display_methods.get(&span).cloned() else {
            return operand;
        };
        let place = self.materialize_operand_to_place(operand, self.resolve_ty(span), scope, hir_span(span), out);
        let receiver = bir::Operand::place(place, bir::OwnershipFact::Borrow, false);
        let target = bir::MethodTarget {
            name: canonical.declaration_name.clone(),
            canonical: Some(canonical),
            trait_arguments: None,
            native_trait_delegation: None,
            operation: None,
            intrinsic_carrier: None,
            loaf_trait: None,
            type_args: Vec::new(),
            binding: bir::ArgumentBinding::resolved_positional(0),
        };
        self.push_call_temp(
            bir::Callee::Method(target),
            vec![bir::ArgumentElement::One(receiver)],
            IncanType::Primitive(IncanPrimitiveType::Str),
            scope,
            hir_span(span),
            false,
            out,
        )
    }

    /// Give each positional `print`/`println` argument whose checked type is a type parameter its display text as
    /// generic code spells it, through the type argument's own display ([`bir::FormatStyle::TypeParameterDisplay`]).
    ///
    /// Legacy prints such a value with `{}`, so a closed instance must not apply the formatting a concrete value of
    /// that type receives (an integral float keeps no fractional part); the argument becomes that one-part formatted
    /// string. Arguments of any other type, and calls whose written arguments do not line up one-to-one with their
    /// lowered elements, are left as lowered.
    pub(super) fn display_type_parameter_arguments(
        &mut self,
        args: &[ast::CallArg],
        operands: &mut [bir::ArgumentElement],
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) {
        if args.len() != operands.len() {
            return;
        }
        for (arg, element) in args.iter().zip(operands.iter_mut()) {
            let ast::CallArg::Positional(expr) = arg else {
                continue;
            };
            if !matches!(self.resolve_ty(expr.span), IncanType::TypeVar(_)) {
                continue;
            }
            let bir::ArgumentElement::One(operand) = element else {
                continue;
            };
            self.record_runtime_requirement(AbiV0RuntimeRequirement::RuntimeHelper("fstring".to_string()));
            self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
            let displayed = self.push_assign_temp(
                bir::Rvalue::Format(vec![bir::FormatPart::Expr {
                    operand: Box::new(operand.clone()),
                    style: bir::FormatStyle::TypeParameterDisplay,
                }]),
                IncanType::Primitive(IncanPrimitiveType::Str),
                scope,
                hir_span(expr.span),
                out,
            );
            *element = bir::ArgumentElement::One(displayed);
        }
    }

    /// Return the typechecker's callable type for a closure or local partial value that Body IR constructs itself.
    ///
    /// Local partials use the typechecker's canonical full signature with overrideable preset-default slots, so the
    /// binding, its [`bir::Rvalue::Closure`], and a later [`Self::lower_call`] share one arity/default contract.
    pub(in crate::body_ir) fn callable_value_ty(&self, expr: &ast::Spanned<ast::Expr>) -> Option<IncanType> {
        match &expr.node {
            ast::Expr::Closure(_, _) | ast::Expr::Partial(_) => Some(self.resolve_ty(expr.span)),
            _ => None,
        }
    }
}

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Invoke the callable a receiver's field holds in place. The checker selected a held function signature
    /// or the field value's call hook when no declared method had the written name.
    pub(super) fn lower_stored_callable_method_call(
        &mut self,
        recv: &ast::Spanned<ast::Expr>,
        name: &str,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let (args, span, scope) = (call.args, call.span, call.scope);
        if let Some(field) = self.type_info.calls.body_ir_stored_callable_fields.get(&span)
            && let Some(dispatch) = self.type_info.resolved_operator_call(span)
            && dispatch.kind.is_callable()
        {
            let mut place = self.lower_checked_field_base(recv, span, scope, out);
            place
                .projection
                .push(bir::PlaceElem::field(&field.declaration_name, Some(field.clone())));
            return Some(self.lower_call_operator_place(place, name, dispatch.method.clone(), Vec::new(), call, out));
        }
        let field = self
            .type_info
            .resolved_identity(span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Field)?;
        let mutable = self.stored_place_is_mutable(field);
        let slots = self.type_info.body_ir_call_site_callable_params(span)?;
        let mut place = self.lower_checked_field_base(recv, span, scope, out);
        place
            .projection
            .extend(self.lower_checked_field_projections(recv, name, span));
        let slots = slots
            .iter()
            .map(|parameter| DeclaredSlot::from_held_checked_param(parameter, self.type_info))
            .collect();
        Some(self.call_stored_callable(place, slots, args, span, scope, mutable, out))
    }

    /// Identify a physical callable loan through the checked binding identity, even when it shadows another local.
    pub(super) fn checked_callable_alias(&self, expression: &ast::Spanned<ast::Expr>) -> Option<bir::Place> {
        let identity = self.type_info.resolved_identity(expression.span)?;
        Some(self.alias_referent_place(self.input_alias(identity)?))
    }

    /// Invoke a callable through its stored alias using the same read as a direct call through the field.
    pub(super) fn lower_alias_callable_call(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        place: bir::Place,
        call: &CallLoweringSite<'_>,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let ty = self.resolve_ty(expression.span);
        if call.type_args.is_empty()
            && let IncanType::Function { params, .. } = ty.callable_view_signature()
        {
            let slots =
                super::super::args::held_slots(params, self.type_info.body_ir_call_site_callable_params(call.span));
            return self.call_stored_callable(
                place,
                slots,
                call.args,
                call.span,
                call.scope,
                ty.stored_callable_requires_mut(),
                out,
            );
        }
        self.unsupported_operand(
            "callable alias needs a checked function signature without type application".into(),
            call.scope,
            call.hir_span,
            out,
        )
    }

    /// Call a stored instance field in place. A property or module storage read is evaluated by the ordinary
    /// expression route so its getter or global storage access runs before the arguments.
    pub(super) fn lower_stored_callable_expression_call(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        if let ast::Expr::Paren(inner) = &expression.node {
            return self.lower_stored_callable_expression_call(inner, args, span, scope, out);
        }
        if matches!(expression.node, ast::Expr::Index(..))
            && self
                .type_info
                .calls
                .stored_callable_places
                .contains_key(&expression.span)
        {
            let ty = self.resolve_ty(expression.span);
            if !ty.stored_callable_requires_mut() {
                return None;
            }
            let IncanType::Function { params, .. } = ty.callable_view_signature() else {
                return None;
            };
            let slots = super::super::args::held_slots(params, self.type_info.body_ir_call_site_callable_params(span));
            let place = self.lower_expr_to_place(expression, scope, out);
            return Some(self.call_stored_callable(
                place,
                slots,
                args,
                span,
                scope,
                ty.stored_callable_requires_mut(),
                out,
            ));
        }
        let ast::Expr::Field(base, name) = &expression.node else {
            return None;
        };
        if self.is_property_read(expression.span) || self.is_module_namespace_span(base.span) {
            return None;
        }
        let ty = self.resolve_ty(expression.span);
        let IncanType::Function { params, .. } = ty.callable_view_signature() else {
            return None;
        };
        if params
            .iter()
            .any(|parameter| parameter.kind != IncanCallableParamKind::Normal)
        {
            return None;
        }
        let slots = super::super::args::held_slots(params, self.type_info.body_ir_call_site_callable_params(span));
        let mut place = self.lower_checked_field_base(base, expression.span, scope, out);
        place
            .projection
            .extend(self.lower_checked_field_projections(base, name, expression.span));
        Some(self.call_stored_callable(place, slots, args, span, scope, ty.stored_callable_requires_mut(), out))
    }

    /// Select callable access from the local settlement or the exact admitted provider layout.
    fn stored_place_is_mutable(&self, field: &incan_semantics_core::CanonicalSymbolId) -> bool {
        if self
            .lowering_facts
            .stored_callable_contracts
            .is_some_and(|contracts| contracts.permits_mutation(field))
        {
            return true;
        }
        self.declarations.field_owners(field).any(|owner| {
            owner
                .field_identities
                .iter()
                .zip(&owner.field_types)
                .any(|(identity, ty)| identity == field && ty.stored_callable_requires_mut())
        })
    }

    /// Bind a stored callable's arguments and call the value its place holds, borrowing that place for the call.
    fn call_stored_callable(
        &mut self,
        place: bir::Place,
        slots: Vec<DeclaredSlot>,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        mutable: bool,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let shared = slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| matches!(slot.ty, IncanType::Ref(_)).then_some(index))
            .collect::<Vec<_>>();
        let explicit = self.bind_held_input_args(args, span, scope, out);
        let (mut operands, binding) = match explicit
            .unwrap_or_else(|| self.bind_declared_args("stored callable", Some(slots), args, scope, out))
        {
            Ok(bound) => bound,
            Err(description) => return self.unsupported_operand(description, scope, hir_span_value, out),
        };
        self.share_argument_slots(&mut operands, &binding, &shared);
        let callee = bir::Callee::Function(bir::CallableTarget::Local(bir::LocalCallableTarget {
            operand: bir::PlaceOperand {
                place,
                fact: if mutable {
                    bir::OwnershipFact::MutBorrow
                } else {
                    bir::OwnershipFact::Borrow
                },
                last_use: false,
            },
            binding,
        }));
        let ty = self.resolve_ty(span);
        self.push_call_temp(callee, operands, ty, scope, hir_span_value, false, out)
    }
}
