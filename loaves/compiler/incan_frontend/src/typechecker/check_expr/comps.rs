//! Check comprehensions and closures.
//!
//! This module implements comprehensions, generator expressions, and closure expressions, introducing local bindings
//! and type-checking the generated element/value expressions in a nested scope.

use crate::ast::{ComprehensionClause, DictComp, Expr, ForwardingSuite, GeneratorExpr, ListComp, Param, Span, Spanned};
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{CallableParam, ResolvedType, ScopeKind, Symbol, SymbolKind, VariableInfo};
use crate::typechecker::helpers::{dict_ty, generator_ty, list_ty};

use super::TypeChecker;

impl TypeChecker {
    /// Check a forwarding declaration's suite inside the closure's lexical return scope.
    pub(super) fn check_forwarding_suite(&mut self, suite: &ForwardingSuite) -> ResolvedType {
        let result = self.resolve_type_checked(&suite.result);
        self.symbols.set_return_type(result.clone());
        for statement in &suite.body {
            self.check_statement(statement);
        }
        result
    }

    /// Return whether contextual callable output still contains a method-level type variable to infer.
    fn closure_output_needs_inference(ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::TypeVar(_) => true,
            ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => {
                args.iter().any(Self::closure_output_needs_inference)
            }
            ResolvedType::Function(params, output) => {
                params
                    .iter()
                    .any(|param| Self::closure_output_needs_inference(&param.ty))
                    || Self::closure_output_needs_inference(output)
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => Self::closure_output_needs_inference(inner),
            ResolvedType::FrozenDict(key, value) => {
                Self::closure_output_needs_inference(key) || Self::closure_output_needs_inference(value)
            }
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
            | ResolvedType::Named(_)
            | ResolvedType::Trait(_)
            | ResolvedType::SelfType
            | ResolvedType::RustPath(_)
            | ResolvedType::CallSiteInfer
            | ResolvedType::Unknown => false,
        }
    }

    /// Type-check a generator expression and retain each clause's checked nominal element for Body IR bindings.
    pub(in crate::typechecker::check_expr) fn check_generator_expr(
        &mut self,
        generator: &GeneratorExpr,
        _span: Span,
    ) -> ResolvedType {
        self.note_lazy_result_body();
        self.symbols.enter_scope(ScopeKind::Block);
        let mut previous_views = None;

        for clause in &generator.clauses {
            match clause {
                ComprehensionClause::For { pattern, iter } => {
                    let iter_ty = self.check_expr(iter);
                    let elem_ty = self.infer_iterator_element_type_from_expr(iter, &iter_ty);
                    // The iterated place is resolved before the clause's bindings shadow it.
                    let item_views = self.generator_item_views(iter, &pattern.node);
                    // Record the element type at the pattern's own span, exactly as `check_for_stmt` does for a
                    // statement `for` (#1125). Body IR reads a clause pattern's type back through
                    // `TypeCheckInfo::expr_type`, so without this a destructuring clause binds names typed
                    // `Unknown` even though the element type is fully resolved right here -- and the same
                    // source destructured by a statement `for` would bind them concretely (#1161).
                    self.record_expr_type(pattern.span, elem_ty.clone());
                    self.define_for_pattern_bindings(pattern, &elem_ty);
                    self.retain_body_ir_iteration_binding(pattern, iter);
                    let entered = self.enter_item_views(item_views);
                    previous_views.get_or_insert(entered);
                }
                ComprehensionClause::If(condition) => {
                    let cond_ty = self.check_expr(condition);
                    self.validate_truthiness_condition(&cond_ty, condition);
                }
            }
        }

        let result_elem_ty = self.check_expr(&generator.expr);
        if let Some(previous) = previous_views {
            self.exit_pattern_views(previous);
        }
        self.symbols.exit_scope();

        generator_ty(result_elem_ty)
    }

    /// Type-check a list comprehension and retain its iterable's checked nominal element under the clause binding.
    ///
    /// An expected list destination checks the produced expression against that list's element type, just as it does
    /// for a list literal. Nested comprehensions receive the nested element destination recursively, so an open
    /// constructor such as `None` is settled by the annotation at every level rather than reaching Body IR as
    /// `Option[?]`.
    pub(in crate::typechecker::check_expr) fn check_list_comp(
        &mut self,
        comp: &ListComp,
        _span: Span,
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        let iter_ty = self.check_expr(&comp.iter);
        self.plan_comprehension_collection_source(&comp.iter, &iter_ty);
        let elem_ty = self.infer_iterator_element_type_from_expr(&comp.iter, &iter_ty);
        // The iterated place is resolved before the clause's bindings shadow it.
        let item_views = self.read_only_comprehension_item_views(&comp.iter, &comp.pattern.node);

        self.symbols.enter_scope(ScopeKind::Block);
        // See `check_generator_expr` for why the element type is recorded at the pattern's span.
        self.record_expr_type(comp.pattern.span, elem_ty.clone());
        self.define_for_pattern_bindings(&comp.pattern, &elem_ty);
        self.retain_body_ir_iteration_binding(&comp.pattern, &comp.iter);
        let previous_views = self.enter_item_views(item_views);

        if let Some(filter) = &comp.filter {
            self.check_expr(filter);
        }

        let expected_elem_ty = self.list_expected_element_type(expected);
        let result_elem_ty = self.check_expr_with_expected(&comp.expr, expected_elem_ty.as_ref());
        // A side an `Ok(...)` or `Err(...)` element leaves open is built with a type all the same (#1561).
        let result_elem_ty = self.settle_open_constructor_side(&comp.expr, result_elem_ty);
        self.exit_pattern_views(previous_views);
        self.symbols.exit_scope();

        list_ty(result_elem_ty)
    }

    /// Check a dict comprehension, preserving checked nominal element owners and refusing unhashable keys (#1758).
    pub(in crate::typechecker::check_expr) fn check_dict_comp(&mut self, comp: &DictComp, _span: Span) -> ResolvedType {
        let iter_ty = self.check_expr(&comp.iter);
        self.plan_comprehension_collection_source(&comp.iter, &iter_ty);
        let elem_ty = self.infer_iterator_element_type_from_expr(&comp.iter, &iter_ty);
        // A dict comprehension reads the items it changes in place, as a list comprehension does (#1561).
        let item_views = self.read_only_comprehension_item_views(&comp.iter, &comp.pattern.node);

        self.symbols.enter_scope(ScopeKind::Block);
        // See `check_generator_expr` for why the element type is recorded at the pattern's span.
        self.record_expr_type(comp.pattern.span, elem_ty.clone());
        self.define_for_pattern_bindings(&comp.pattern, &elem_ty);
        self.retain_body_ir_iteration_binding(&comp.pattern, &comp.iter);
        let previous_views = self.enter_item_views(item_views);

        if let Some(filter) = &comp.filter {
            self.check_expr(filter);
        }

        let key_ty = self.check_expr(&comp.key);
        let val_ty = self.check_expr(&comp.value);
        self.exit_pattern_views(previous_views);
        self.symbols.exit_scope();
        self.refuse_unhashable_collection_member(HashedCollectionRole::DictKey, &key_ty, comp.key.span);

        dict_ty(key_ty, val_ty)
    }

    /// Check a closure expression, retaining separately validated implicit parameter storage for Body IR.
    /// The returned function keeps legacy's parameter types; private requirements never replace its lexical symbols.
    pub(in crate::typechecker::check_expr) fn check_closure(
        &mut self,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
        span: Span,
    ) -> ResolvedType {
        if matches!(body.node, Expr::ForwardingSuite(_))
            && !matches!(params, [parameter]
                if matches!(self.callable_type_application(&parameter.node.ty.node),
                    Some((incan_lang::lang::stdlib::signature::Operation::Arguments, _))))
        {
            self.errors.push(crate::diagnostics::CompileError::type_error(
                "A nested forwarding declaration requires an ArgumentsOf parameter".to_owned(),
                span,
            ));
            return ResolvedType::Unknown;
        }
        self.note_closure_captures(params, body, span);
        self.symbols.enter_scope(ScopeKind::Function);

        let prev_in_async_body = self.in_async_body;
        self.in_async_body = false;
        let prev_return_error_type = self.current_return_error_type.take();

        let param_types: Vec<_> = params
            .iter()
            .map(|p| {
                self.refuse_rust_borrow_spellings(&p.node.ty);
                let annotation = self.parameter_annotation(p, false);
                let ty = self.resolve_type_checked(&annotation);
                let ty = self.canonical_borrow_type(ty, false);
                self.validate_protected_builtin_binding(&p.node.name, p.span);
                self.symbols.define_with_target_kind(
                    Symbol {
                        name: p.node.name.clone(),
                        kind: SymbolKind::Variable(VariableInfo {
                            ty: ty.clone(),
                            is_mutable: false,
                            is_used: false,
                        }),
                        span: p.span,
                        scope: 0,
                    },
                    incan_semantics_core::SemanticSourceTargetKind::Parameter,
                );
                self.record_write_target_identity(p.span, &p.node.name);
                CallableParam::named(p.node.name.clone(), ty, p.node.kind)
            })
            .collect();

        let errors_before_body = self.errors.len();
        let previous_callable = self.deferred_callable.clone();
        let deferred = self.enter_closure_body(span, &param_types, &ResolvedType::Unknown);
        self.enter_mut_param_closure();
        let return_ty = self.check_expr(body);
        self.exit_mut_param_closure();
        if let Some(identity) = deferred {
            self.check_closure_body(&identity, previous_callable, params, body, &return_ty);
        }
        self.retain_checked_bracket_captures(params, body, span);
        // A side the body's `Ok(...)` or `Err(...)` leaves open is built with a type all the same (#1561).
        let return_ty = self.settle_open_closure_result_side(body, return_ty, None);
        self.current_return_error_type = prev_return_error_type;
        self.in_async_body = prev_in_async_body;
        self.symbols.exit_scope();

        if self.errors.len() == errors_before_body {
            self.retain_body_ir_implicit_closure_parameters(params, &param_types, &return_ty, body, span);
        }
        ResolvedType::Function(param_types, Box::new(return_ty))
    }

    /// Infer implicit closure parameters only when the expected union contains one callable shape of that arity.
    /// Competing callable shapes retain ordinary closure checking rather than selecting one by member order.
    pub(in crate::typechecker::check_expr) fn check_closure_with_union_expected(
        &mut self,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
        members: &[ResolvedType],
        span: Span,
    ) -> ResolvedType {
        let mut candidates =
            members
                .iter()
                .filter_map(|member| match member.stored_callable_signature().unwrap_or(member) {
                    ResolvedType::Function(inputs, result) if inputs.len() == params.len() => Some((inputs, result)),
                    _ => None,
                });
        if let Some((inputs, result)) = candidates.next()
            && candidates.next().is_none()
        {
            return self.check_closure_with_expected(params, body, inputs, result, span);
        }
        self.check_closure(params, body, span)
    }

    /// Type-check a closure expression against an expected function shape.
    pub(in crate::typechecker::check_expr) fn check_closure_with_expected(
        &mut self,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
        expected_params: &[CallableParam],
        expected_ret: &ResolvedType,
        span: Span,
    ) -> ResolvedType {
        if params.len() != expected_params.len() {
            self.errors.push(errors::builtin_arity(
                "closure",
                expected_params.len(),
                params.len(),
                span,
            ));
            return ResolvedType::Unknown;
        }

        self.note_closure_captures(params, body, span);
        self.symbols.enter_scope(ScopeKind::Function);

        let prev_in_async_body = self.in_async_body;
        self.in_async_body = false;
        let prev_return_error_type = self.current_return_error_type.take();

        let param_types: Vec<_> = params
            .iter()
            .zip(expected_params.iter())
            .map(|(param, expected)| {
                let ty = match self.function_input_mode(&expected.ty) {
                    Some((incan_semantics_core::IncanInputAccess::Shared, value)) => {
                        ResolvedType::Ref(Box::new(value.clone()))
                    }
                    Some((_, value)) => value.clone(),
                    None => expected.ty.clone(),
                };
                self.validate_protected_builtin_binding(&param.node.name, param.span);
                self.symbols.define_with_target_kind(
                    Symbol {
                        name: param.node.name.clone(),
                        kind: SymbolKind::Variable(VariableInfo {
                            ty: ty.clone(),
                            is_mutable: false,
                            is_used: false,
                        }),
                        span: param.span,
                        scope: 0,
                    },
                    incan_semantics_core::SemanticSourceTargetKind::Parameter,
                );
                self.record_write_target_identity(param.span, &param.node.name);
                // The closure takes each argument the way the expected shape passes it, `mut` marker included.
                CallableParam::named(param.node.name.clone(), expected.ty.clone(), param.node.kind)
                    .with_mut(expected.is_mut)
            })
            .collect();

        let previous_callable = self.deferred_callable.clone();
        let deferred = self.enter_closure_body(span, &param_types, expected_ret);
        self.enter_mut_param_closure();
        let return_ty = self.check_expr_with_expected(body, Some(expected_ret));
        if expected_params.iter().any(|slot| {
            self.function_input_mode(&slot.ty)
                .is_some_and(|(access, _)| access == incan_semantics_core::IncanInputAccess::Shared)
        }) {
            self.record_value_destination_if_compatible(body.span, &return_ty, expected_ret);
        }
        let executable_return = self.body_ir_checked_value_type(body.span).unwrap_or(&return_ty).clone();
        self.exit_mut_param_closure();
        if let Some(identity) = deferred {
            self.check_closure_body(&identity, previous_callable, params, body, &executable_return);
        }
        self.retain_checked_bracket_captures(params, body, span);
        if !matches!(return_ty, ResolvedType::Unknown) && !self.types_compatible(&return_ty, expected_ret) {
            self.errors.push(errors::type_mismatch(
                &self.diagnostic_type(&expected_ret),
                &self.diagnostic_type(&return_ty),
                body.span,
            ));
        }

        self.current_return_error_type = prev_return_error_type;
        self.in_async_body = prev_in_async_body;
        self.symbols.exit_scope();

        // An open expected result (a `map` callback's) is the body's type, as a result type left to inference is.
        let resolved_return =
            if Self::closure_output_needs_inference(expected_ret) || matches!(expected_ret, ResolvedType::Unknown) {
                return_ty
            } else {
                // An expected result with an open side, such as the success side of an `and_then` callback when the
                // call has no expected type, takes that side from the body: the callback returns what its body does.
                let mut resolved = expected_ret.clone();
                super::fill_open_result_parts(&mut resolved, &return_ty, false);
                resolved
            };
        // A side the body's `Ok(...)` or `Err(...)` leaves open and the expected type does not fix, such as the error
        // side of an `or_else` callback's `Ok(...)`, is built with a type all the same (#1561).
        let resolved_return = self.settle_open_closure_result_side(body, resolved_return, Some(expected_ret));
        self.retain_body_ir_closure_type(span, &param_types, &resolved_return, &executable_return);
        ResolvedType::Function(param_types, Box::new(resolved_return))
    }
}
