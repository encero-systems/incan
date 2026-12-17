//! Check control-flow-ish expressions (`await`, `?`, `if`, and ranges).
//!
//! These helpers validate expressions that affect control flow or propagate errors, such as the `?` operator and
//! `if` expressions (treated as statement-like blocks in the current checker).

use crate::ast::{Expr, IfExpr, LoopExpr, RaceForBody, RaceForExpr, Span, Spanned, Statement};
use crate::diagnostics::errors;
use crate::symbols::{ResolvedType, ScopeKind, Symbol, SymbolKind, TypeInfo, VariableInfo, union_ty};

use super::TypeChecker;
use crate::typechecker::helpers::result_ty;
use crate::typechecker::{CheckedCallTarget, LoopContextKind};
use incan_lang::interop::RustItemKind;
use incan_lang::lang::surface::types::{self as surface_types, SurfaceTypeId};
use incan_lang::lang::traits::{self as builtin_traits, TraitId};

impl TypeChecker {
    /// Type-check an `await` expression.
    ///
    /// By the time we reach this method the registry has already confirmed that the `await` feature is active (via
    /// `typecheck_surface_expr_action`), so no additional feature-gate check is needed here. The enclosing callable
    /// must be `async` (`in_async_body`). Closure bodies are not async contexts: `check_closure` clears
    /// `in_async_body` while typechecking the body.
    pub(in crate::typechecker::check_expr) fn check_await(
        &mut self,
        inner: &Spanned<Expr>,
        span: Span,
    ) -> ResolvedType {
        if !self.in_async_body {
            self.errors.push(errors::await_outside_async(span));
            return ResolvedType::Unknown;
        }

        let prev_await_operand_span = self.await_operand_span.replace(inner.span);
        let inner_ty = self.check_expr(inner);
        self.await_operand_span = prev_await_operand_span;
        if let Some(never) = Self::never_after_operands([&inner_ty]) {
            return never;
        }

        if let Some(output_ty) = self.await_output_type(inner, &inner_ty) {
            self.retain_open_await_value(inner.span, span);
            self.retain_body_ir_await_output(inner, &output_ty, span);
            return output_ty;
        }

        self.errors.push(errors::type_mismatch(
            "Awaitable[_]",
            &self.diagnostic_type(&inner_ty),
            span,
        ));
        ResolvedType::Unknown
    }

    /// Preserve a selected operand's concrete output before legacy async checking reopens its declaration binders.
    /// Source async calls keep their logical result while structural awaitable carriers expose their payload.
    fn retain_body_ir_await_output(&mut self, inner: &Spanned<Expr>, legacy: &ResolvedType, span: Span) {
        let Some(actual) = self.body_ir_checked_value_type(inner.span).cloned() else {
            return;
        };
        let output = if self.expr_is_async_call_realization(inner) {
            Some(actual.async_callable_output().cloned().unwrap_or(actual))
        } else {
            self.await_output_type_from_type(&actual)
        };
        let Some(output) = output.filter(|output| self.types_compatible(legacy, output)) else {
            return;
        };
        let output = self.body_ir_close_value_parts(legacy, &output);
        self.type_info.expressions.body_ir_expr_types.insert(span, output);
    }

    /// Resolve the output type of one checked await operand.
    fn await_output_type(&mut self, expr: &Spanned<Expr>, ty: &ResolvedType) -> Option<ResolvedType> {
        if self.expr_is_async_call_realization(expr) {
            return Some(ty.clone());
        }
        if self.rust_associated_type(ty, "std::future::Future", "Output").is_none()
            && let Some(future) = self.rust_associated_type(ty, "std::future::IntoFuture", "IntoFuture")
        {
            let output = self.rust_associated_type(&future, "std::future::Future", "Output")?;
            self.type_info.rust.await_conversions.insert(
                expr.span,
                crate::typechecker::RustCheckedCall {
                    storage: None,
                    source_type_parameters: self.native_call_type_parameters(),
                    signature_loans: Vec::new(),
                    receiver_adjustments: Vec::new(),
                    path: "std::future::IntoFuture::into_future".into(),
                    type_arguments: vec![ty.clone()],
                    parameters: vec![crate::symbols::CallableParam::positional(ty.clone())],
                    return_type: future,
                    result_item_path: None,
                    has_receiver: true,
                },
            );
            return Some(output);
        }
        self.await_output_type_from_type(ty)
    }

    /// Recognize the same checked async call under grouping and propagation that a task argument or await admits.
    pub(in crate::typechecker::check_expr) fn expr_is_async_call_realization(&mut self, expr: &Spanned<Expr>) -> bool {
        if self.type_info.calls.body_ir_async_call_targets.contains_key(&expr.span)
            || self.type_info.rust.async_call_realizations.contains(&expr.span)
            || self
                .type_info
                .calls
                .body_ir_call_result_types
                .get(&expr.span)
                .and_then(ResolvedType::async_callable_output)
                .is_some()
        {
            return true;
        }
        if let Expr::Paren(inner) | Expr::Try(inner) = &expr.node {
            return self.expr_is_async_call_realization(inner);
        }
        match self.type_info.checked_expr_call_target(&expr.node) {
            Some(CheckedCallTarget::Direct(callee)) => self.call_expr_is_async(callee),
            // A member of an imported module follows the module's function declaration (#1561).
            Some(CheckedCallTarget::Method(base, method)) if self.imported_module_for_expr(base).is_some() => {
                self.module_function_member_is_async(base, method)
            }
            Some(CheckedCallTarget::Method(base, method)) => self.method_call_expr_is_async(base, method),
            Some(CheckedCallTarget::Indexed(_)) | None => false,
        }
    }

    /// Return whether a call callee resolves to an async function.
    fn call_expr_is_async(&mut self, callee: &Spanned<Expr>) -> bool {
        match &callee.node {
            Expr::Ident(name) => self.lookup_symbol(name).is_some_and(|sym| {
                match &sym.kind {
                    SymbolKind::Function(info) => info.is_async,
                    SymbolKind::RustItem(info) => {
                        matches!(&info.metadata, Some(metadata) if matches!(&metadata.kind, RustItemKind::Function(sig) if sig.is_async))
                    }
                    SymbolKind::Variable(_) => self
                        .type_info
                        .declarations
                        .decorated_function_bindings_by_span
                        .get(&sym.span)
                        .is_some_and(|binding| binding.is_async),
                    _ => false,
                }
            }),
            Expr::Field(base, member) => self.module_function_member_is_async(base, member),
            _ => false,
        }
    }

    /// Return whether `base.member` names an async function of the module `base` binds (`import std.async.time`, then
    /// `time.sleep`): a function declared `async`, or an overload set whose every overload is.
    fn module_function_member_is_async(&mut self, base: &Spanned<Expr>, member: &str) -> bool {
        self.imported_module_for_expr(base)
            .and_then(|(_, module_path)| self.resolve_imported_module_function_member(&module_path, member))
            .is_some_and(|kind| match kind {
                SymbolKind::Function(info) => info.is_async,
                SymbolKind::FunctionOverloads(overloads) => {
                    !overloads.is_empty() && overloads.iter().all(|overload| overload.info.is_async)
                }
                _ => false,
            })
    }

    /// Return whether a method-call receiver resolves to an async method.
    fn method_call_expr_is_async(&self, base: &Spanned<Expr>, method: &str) -> bool {
        let Some(base_ty) = self.type_info.expr_type(base.span) else {
            return false;
        };
        // A receiver reached through a borrow calls its referent's methods (RFC 164).
        let base_ty = &crate::typechecker::helpers::borrowed_value_type(base_ty.clone());
        if self.known_surface_async_method(base_ty, method) {
            return true;
        }
        if let ResolvedType::RustPath(path) = base_ty {
            return self.rust_method_signature(path, method).is_some_and(|sig| sig.is_async);
        }
        let type_name = match base_ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            _ => return false,
        };
        match self.lookup_semantic_type_info(type_name) {
            Some(TypeInfo::Model(info)) => {
                Self::method_set_has_async_method(&info.methods, &info.method_overloads, method)
            }
            Some(TypeInfo::Class(info)) => {
                Self::method_set_has_async_method(&info.methods, &info.method_overloads, method)
            }
            Some(TypeInfo::Enum(info)) => {
                Self::method_set_has_async_method(&info.methods, &info.method_overloads, method)
            }
            Some(TypeInfo::Newtype(info)) => {
                if info.methods.get(method).is_some_and(|method_info| method_info.is_async) {
                    return true;
                }
                if info.is_rusttype
                    && let ResolvedType::RustPath(path) = &info.underlying
                {
                    return self.rust_method_signature(path, method).is_some_and(|sig| sig.is_async);
                }
                false
            }
            _ => false,
        }
    }

    /// Return whether a method map or overload set contains an async method with this name.
    fn method_set_has_async_method(
        methods: &std::collections::HashMap<String, crate::symbols::MethodInfo>,
        overloads: &std::collections::HashMap<String, Vec<crate::symbols::MethodInfo>>,
        method: &str,
    ) -> bool {
        methods.get(method).is_some_and(|info| info.is_async)
            || overloads
                .get(method)
                .is_some_and(|items| items.iter().any(|info| info.is_async))
    }

    /// Return whether a known stdlib surface receiver exposes this async method.
    fn known_surface_async_method(&self, receiver_ty: &ResolvedType, method: &str) -> bool {
        match receiver_ty {
            ResolvedType::Named(name) if surface_types::from_str(name.as_str()) == Some(SurfaceTypeId::Semaphore) => {
                matches!(method, "acquire")
            }
            ResolvedType::Generic(name, _) if surface_types::from_str(name.as_str()) == Some(SurfaceTypeId::Mutex) => {
                matches!(method, "lock")
            }
            ResolvedType::Generic(name, _) if surface_types::from_str(name.as_str()) == Some(SurfaceTypeId::RwLock) => {
                matches!(method, "read" | "write")
            }
            _ => false,
        }
    }

    /// Resolve the output type yielded by awaiting a checked awaitable type.
    pub(in crate::typechecker) fn await_output_type_from_type(&self, ty: &ResolvedType) -> Option<ResolvedType> {
        if let Some(output) = self.rust_associated_type(ty, "std::future::Future", "Output") {
            return Some(output);
        }
        if let Some(future) = self.rust_associated_type(ty, "std::future::IntoFuture", "IntoFuture") {
            return self.rust_associated_type(&future, "std::future::Future", "Output");
        }
        if let Some(output) = self.runtime_join_handle_output(ty) {
            return Some(output);
        }
        if let Some(name) = self.generic_placeholder_name(ty) {
            return self.await_output_type_from_active_bound(name);
        }
        match ty {
            ResolvedType::Unknown => Some(ResolvedType::Unknown),
            ResolvedType::TypeVar(name) => self.await_output_type_from_active_bound(name),
            ResolvedType::Generic(name, args)
                if builtin_traits::from_str(name.as_str()) == Some(TraitId::Awaitable) && args.len() == 1 =>
            {
                args.first().cloned()
            }
            ResolvedType::Named(name) => self
                .instantiated_trait_args_for_type(name, &[], builtin_traits::as_str(TraitId::Awaitable))
                .and_then(|args| args.first().cloned()),
            ResolvedType::Generic(name, args) => self
                .instantiated_trait_args_for_type(name, args, builtin_traits::as_str(TraitId::Awaitable))
                .and_then(|args| args.first().cloned()),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.await_output_type_from_type(inner),
            _ => None,
        }
    }

    /// Resolve the registry-owned task handle's await output when selected Loaf metadata omits its native associated
    /// type. Runtime provenance is required so an equal-spelled source type cannot acquire task semantics.
    fn runtime_join_handle_output(&self, ty: &ResolvedType) -> Option<ResolvedType> {
        let projected;
        let native = if let Some(target) = self.rusttype_native_target(ty) {
            projected = target;
            &projected
        } else {
            ty
        };
        let ResolvedType::Generic(base, arguments) = native else {
            return None;
        };
        if surface_types::from_runtime_rust_path(base) != Some(SurfaceTypeId::JoinHandle)
            || !self.type_info.runtime_owner_admitted(SurfaceTypeId::JoinHandle)
        {
            return None;
        }
        let [payload] = arguments.as_slice() else {
            return None;
        };
        Some(result_ty(
            payload.clone(),
            ResolvedType::Named(surface_types::TASK_JOIN_ERROR_TYPE_NAME.to_string()),
        ))
    }

    /// Resolve `Awaitable[T]` output from active generic bounds for one placeholder.
    fn await_output_type_from_active_bound(&self, placeholder_name: &str) -> Option<ResolvedType> {
        let awaitable = builtin_traits::as_str(TraitId::Awaitable);
        self.innermost_type_param_bounds(placeholder_name)?
            .iter()
            .find(|bound| bound.name == awaitable && bound.type_args.len() == 1)
            .and_then(|bound| bound.type_args.first().cloned())
    }

    /// Type-check an expression-form `race for value:` block.
    pub(in crate::typechecker::check_expr) fn check_race_for(
        &mut self,
        race: &RaceForExpr,
        span: Span,
    ) -> ResolvedType {
        self.validate_protected_builtin_binding(&race.binding.node, race.binding.span);
        if !self.in_async_body {
            self.errors.push(errors::await_outside_async(span));
            return ResolvedType::Unknown;
        }

        let mut arm_binding_types = Vec::with_capacity(race.arms.len());
        for arm in &race.arms {
            let awaitable_ty = self.check_expr(&arm.awaitable);
            let Some(binding_ty) = self.await_output_type(&arm.awaitable, &awaitable_ty) else {
                self.errors.push(errors::type_mismatch(
                    "Awaitable[_]",
                    &self.diagnostic_type(&awaitable_ty),
                    arm.awaitable.span,
                ));
                arm_binding_types.push(None);
                continue;
            };
            // Body IR lowering consumes this instead of re-deriving the unwrap from the awaitable's own type.
            self.type_info
                .record_race_arm_binding_type(arm.awaitable.span, binding_ty.clone());
            arm_binding_types.push(Some(binding_ty));
        }

        // The header is the one source declaration; each arm below is a type refinement of that declaration rather
        // than a fresh source object. Check awaitables before entering this scope so the winner binding is unavailable
        // until an arm has actually won.
        self.symbols.enter_scope(ScopeKind::Block);
        let header_ty = union_ty(arm_binding_types.iter().flatten().cloned().collect());
        self.symbols.define_with_target_kind(
            Symbol {
                name: race.binding.node.clone(),
                kind: SymbolKind::Variable(VariableInfo {
                    ty: header_ty,
                    is_mutable: false,
                    is_used: false,
                }),
                span: race.binding.span,
                scope: 0,
            },
            incan_semantics_core::SemanticSourceTargetKind::Local,
        );
        self.record_write_target_identity(race.binding.span, &race.binding.node);

        let mut arm_body_types = Vec::with_capacity(race.arms.len());
        for (arm, binding_ty) in race.arms.iter().zip(arm_binding_types) {
            let Some(binding_ty) = binding_ty else {
                arm_body_types.push(ResolvedType::Unknown);
                continue;
            };
            arm_body_types.push(self.check_race_arm_body(&race.binding.node, binding_ty, race.binding.span, &arm.body));
        }
        self.symbols.exit_scope();

        let known_body_types: Vec<_> = arm_body_types
            .into_iter()
            .filter(|ty| !matches!(ty, ResolvedType::Unknown))
            .collect();
        if known_body_types.is_empty() {
            ResolvedType::Unknown
        } else {
            union_ty(known_body_types)
        }
    }

    /// Type-check one race arm body with its arm-local winner binding.
    fn check_race_arm_body(
        &mut self,
        binding: &str,
        binding_ty: ResolvedType,
        binding_span: Span,
        body: &RaceForBody,
    ) -> ResolvedType {
        self.symbols.enter_scope(ScopeKind::Block);
        self.symbols.define_refined_binding(Symbol {
            name: binding.to_string(),
            kind: SymbolKind::Variable(VariableInfo {
                ty: binding_ty,
                is_mutable: false,
                is_used: false,
            }),
            span: binding_span,
            scope: 0,
        });
        self.record_write_target_identity(binding_span, binding);

        let body_ty = match body {
            RaceForBody::Expr(expr) => self.check_expr(expr),
            RaceForBody::Block(stmts) => self.check_race_arm_block_body(stmts),
        };

        self.symbols.exit_scope();
        body_ty
    }

    /// Type-check a block race arm, using a trailing expression statement as the arm value.
    ///
    /// The arm is a statement block of its own for `for` loop planning: only the winning arm runs, so an assignment in
    /// it does not run on every path.
    fn check_race_arm_block_body(&mut self, stmts: &[Spanned<Statement>]) -> ResolvedType {
        let Some((last, prefix)) = stmts.split_last() else {
            return ResolvedType::Unit;
        };

        self.report_unreachable_after_return(stmts);
        for stmt in prefix {
            self.check_statement(stmt);
        }

        match &last.node {
            Statement::Expr(expr) => self.check_expr(expr),
            _ => {
                self.check_statement(last);
                ResolvedType::Unit
            }
        }
    }

    /// Validate the `?` (try) operator.
    ///
    /// Ensures the operand is a `Result` and that its error type is compatible with the enclosing function's declared
    /// error type.
    ///
    /// ## Returns
    ///
    /// The `Ok` type of the `Result`, or [`ResolvedType::Unknown`] on error.
    pub(in crate::typechecker::check_expr) fn check_try(&mut self, inner: &Spanned<Expr>, span: Span) -> ResolvedType {
        self.check_try_with_expected(inner, span, None)
    }

    /// Validate the `?` operator while preserving contextual `Ok` type information.
    pub(in crate::typechecker::check_expr) fn check_try_with_expected(
        &mut self,
        inner: &Spanned<Expr>,
        span: Span,
        expected_ok_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let expected_result_ty = expected_ok_ty.map(|ok_ty| result_ty(ok_ty.clone(), ResolvedType::Unknown));
        let inner_ty = self.check_expr_with_expected(inner, expected_result_ty.as_ref());
        if let Some(never) = Self::never_after_operands([&inner_ty]) {
            return never;
        }

        self.validate_try_result_type(&inner_ty, span)
    }

    /// Validate a previously checked `Result` operand and return its successful type.
    pub(in crate::typechecker) fn validate_try_result_type(
        &mut self,
        inner_ty: &ResolvedType,
        span: Span,
    ) -> ResolvedType {
        if !inner_ty.is_result() {
            self.errors
                .push(errors::try_on_non_result(&self.diagnostic_type(inner_ty), span));
            return ResolvedType::Unknown;
        }

        match (inner_ty.result_err_type(), self.current_return_error_type.clone()) {
            (Some(inner_err), Some(expected_err)) if !self.types_compatible(inner_err, &expected_err) => {
                self.errors.push(errors::incompatible_error_type(
                    &self.diagnostic_type(&expected_err),
                    &self.diagnostic_type(inner_err),
                    span,
                ));
            }
            (Some(_), None) => self.errors.push(errors::try_without_result_return(span)),
            _ => {}
        }

        inner_ty.result_ok_type().cloned().unwrap_or(ResolvedType::Unknown)
    }

    /// Type-check an expression-form `if`, including RFC 068 truthiness validation for its condition.
    pub(in crate::typechecker::check_expr) fn check_if_expr(&mut self, if_expr: &IfExpr, _span: Span) -> ResolvedType {
        let cond_ty = self.check_expr(&if_expr.condition);
        self.validate_truthiness_condition(&cond_ty, &if_expr.condition);

        self.symbols.enter_scope(ScopeKind::Block);
        self.check_statement_block(&if_expr.then_body);
        self.symbols.exit_scope();

        if let Some(else_body) = &if_expr.else_body {
            self.symbols.enter_scope(ScopeKind::Block);
            self.check_statement_block(else_body);
            self.symbols.exit_scope();
        }

        Self::never_after_operands([&cond_ty]).unwrap_or(ResolvedType::Unit)
    }

    /// Type-check a value-producing `loop:` expression.
    ///
    /// The loop body runs in its own block scope so bindings introduced inside the loop do not leak outward.
    /// `break <value>` statements feed their inferred types into the active loop context, which is resolved after
    /// the body finishes checking.
    pub(in crate::typechecker::check_expr) fn check_loop_expr(
        &mut self,
        loop_expr: &LoopExpr,
        expected: Option<&ResolvedType>,
        span: Span,
    ) -> ResolvedType {
        self.symbols.enter_scope(ScopeKind::Block);
        self.push_loop_context(LoopContextKind::Expression, expected.cloned(), span);
        self.check_statement_block(&loop_expr.body);
        let loop_ctx = self.pop_loop_context();
        self.symbols.exit_scope();
        let Some(loop_ctx) = loop_ctx else {
            return ResolvedType::Unknown;
        };

        self.resolve_loop_break_result_type(span, expected, &loop_ctx.break_types)
    }

    /// Type-check a range expression (`start..end`) and return `Range[int]`.
    pub(in crate::typechecker::check_expr) fn check_range_expr(
        &mut self,
        start: &Spanned<Expr>,
        end: &Spanned<Expr>,
    ) -> ResolvedType {
        let start_ty = self.check_expr(start);
        let end_ty = self.check_expr(end);
        if let Some(never) = Self::never_after_operands([&start_ty, &end_ty]) {
            return never;
        }

        if start_ty != ResolvedType::Int {
            self.errors.push(errors::type_mismatch(
                "int",
                &self.diagnostic_type(&start_ty),
                start.span,
            ));
        }
        if end_ty != ResolvedType::Int {
            self.errors
                .push(errors::type_mismatch("int", &self.diagnostic_type(&end_ty), end.span));
        }

        ResolvedType::Generic(surface_types::RANGE_TYPE_NAME.to_string(), vec![ResolvedType::Int])
    }
}
