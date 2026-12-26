//! Const declaration checking, numeric expectations, and const names, expressions, identifiers and tuples.

use super::{
    Arc, BakedConst, CompileError, ConstDecl, ConstEvalResult, ConstEvalState, ConstKind, Expr, IntegerBounds, Literal,
    NumericTypeId, ResolvedType, Span, Spanned, SymbolKind, Type, TypeChecker, UnaryOp, const_float, const_int, errors,
    freeze_const_type, integer_bounds, is_mutable_collection_const_annotation,
};
use crate::symbols::RustImportBindingKind;
use crate::typechecker::ResolvedNamespaceMemberKind;
use incan_lang::interop::{RustItemKind, RustVisibility};
use incan_semantics_core::{SemanticRegistryValue, SemanticSourceTargetKind};

use super::{NumericTy, numeric_ty_from_resolved};

impl TypeChecker {
    /// Resolve a `const` declaration's written annotation to the frozen type the const will carry, rejecting the one
    /// family of annotations that cannot be honored.
    ///
    /// `str`/`bytes` and the frozen wrappers freeze silently: `const X: str = ...` carries `FrozenStr`, which reads
    /// wherever `str` is expected, so the written annotation holds at every use site. A mutable container (`list`,
    /// `dict`, `set`) does not: its frozen wrapper is a different type at every use site, so accepting the annotation
    /// would only move the contradiction to the first call that passes the const along (#1488). That annotation is
    /// rejected here, at its own span, naming the frozen spelling to write instead; the const still resolves as its
    /// frozen type afterwards so the declaration site stays the only place the mismatch is reported. A const whose
    /// annotation spells `FrozenStr` or `FrozenBytes` is recorded, so a runtime literal that reads it keeps its type.
    pub(super) fn resolve_const_annotation(&mut self, konst: &ConstDecl, ann: &Spanned<Type>) -> ResolvedType {
        let resolved = self.resolve_type_checked(ann);
        if matches!(resolved, ResolvedType::FrozenStr | ResolvedType::FrozenBytes) {
            self.frozen_spelled_consts.insert(konst.name.clone());
        }
        let rejected = is_mutable_collection_const_annotation(&resolved);
        let frozen = freeze_const_type(resolved);
        if rejected {
            self.errors.push(errors::const_mutable_collection_annotation(
                &konst.name,
                &ann.node.to_string(),
                &self.diagnostic_type(&frozen),
                ann.span,
            ));
        }
        frozen
    }

    /// Evaluate, type-check, classify, and publish one `const` declaration for later compiler stages.
    pub fn check_and_resolve_const(&mut self, konst: &ConstDecl, decl_span: Span) {
        // ---- Annotation first: its diagnostic lands whether or not the initializer evaluates ----
        let annotation = konst.ty.as_ref().map(|ann| self.resolve_const_annotation(konst, ann));

        // Evaluate (with cycle detection) and update the symbol table entry.
        let mut stack = Vec::new();
        let Some(mut result) = self.eval_const_by_name(&konst.name, &mut stack) else {
            return;
        };

        // Publish classification for downstream stages.
        self.type_info
            .consts
            .const_kinds
            .insert(konst.name.clone(), result.kind);
        if let Some(val) = result.value.clone() {
            self.type_info.consts.const_values.insert(konst.name.clone(), val);
        }
        if let Some(value) = &result.baked {
            self.type_info
                .consts
                .baked_values
                .insert(konst.name.clone(), Arc::clone(value));
        }

        // If an annotation exists, require compatibility.
        if let Some(expected) = annotation {
            match self.const_numeric_value_checked_against_numeric_expected(&result, &expected, &konst.value) {
                Some(true) => result.ty = expected,
                Some(false) => {}
                None if self.types_compatible(&result.ty, &expected) => result.ty = expected,
                None => {
                    self.errors.push(errors::type_mismatch(
                        &self.diagnostic_type(&expected),
                        &self.diagnostic_type(&result.ty),
                        konst.value.span,
                    ));
                }
            }
        } else if matches!(result.ty, ResolvedType::Unknown) {
            self.errors
                .push(errors::const_missing_type_annotation(&konst.name, decl_span));
        }

        // Retain types and identities for storage lowering. The collection literals in this initializer keep the
        // frozen storage the const evaluator selected, including within composite values.
        if result.value.is_none() && !matches!(result.ty, ResolvedType::Unknown) {
            let previous = std::mem::replace(&mut self.checking_const_initializer, true);
            self.check_expr_with_expected(&konst.value, Some(&result.ty));
            self.checking_const_initializer = previous;
        }

        // Record the root initializer type so lowering/codegen can use it.
        self.record_expr_type(konst.value.span, result.ty.clone());
        self.const_eval_cache.insert(konst.name.clone(), result.clone());

        // Update the symbol table type (so later expressions see the refined type).
        if let Some(var_info) = self.lookup_local_variable_info_mut(&konst.name) {
            var_info.ty = result.ty.clone();
        }
    }

    /// Validate a contextual numeric constant. Suffixed tokens and existing exact-width values follow ordinary
    /// assignment compatibility instead of being retyped by their destination.
    pub(super) fn const_numeric_value_checked_against_numeric_expected(
        &mut self,
        result: &ConstEvalResult,
        expected: &ResolvedType,
        expression: &Spanned<Expr>,
    ) -> Option<bool> {
        let mut literal = &expression.node;
        while let Expr::Paren(inner) | Expr::Unary(UnaryOp::Neg, inner) = literal {
            literal = &inner.node;
        }
        if matches!(result.ty, ResolvedType::Numeric(_))
            || matches!(literal, Expr::Literal(Literal::Int(value)) if value.suffix.is_some())
            || matches!(literal, Expr::Literal(Literal::Float(value)) if value.suffix.is_some())
        {
            return None;
        }
        let span = expression.span;
        let target = super::numeric_type_id_for_compat(expected)?;
        if let Some(value) = result.value.as_ref().and_then(const_int) {
            if matches!(target, NumericTypeId::F32 | NumericTypeId::F64) {
                return Some(true);
            }
            match integer_bounds(target)? {
                IntegerBounds::Signed { minimum, maximum }
                    if i128::from(value) < minimum || i128::from(value) > maximum =>
                {
                    self.errors.push(CompileError::type_error(
                        format!(
                            "Integer literal {value} does not fit in {}; valid range is {minimum}..={maximum}",
                            self.diagnostic_type(expected),
                        ),
                        span,
                    ));
                    return Some(false);
                }
                IntegerBounds::Unsigned { maximum } if !u128::try_from(value).is_ok_and(|value| value <= maximum) => {
                    self.errors.push(CompileError::type_error(
                        format!(
                            "Integer literal {value} does not fit in {}; valid range is 0..={maximum}",
                            self.diagnostic_type(expected),
                        ),
                        span,
                    ));
                    return Some(false);
                }
                _ => {}
            }
            return Some(true);
        }

        let value = result.value.as_ref().and_then(const_float)?;
        let fits = match expected {
            ResolvedType::Numeric(NumericTypeId::F32) => value.is_finite() && value.abs() <= f64::from(f32::MAX),
            _ => return None,
        };
        if !fits {
            self.errors.push(CompileError::type_error(
                format!(
                    "Constant value {value} does not fit in {}",
                    self.diagnostic_type(expected)
                ),
                span,
            ));
        }
        Some(fits)
    }

    /// Evaluate the named module-level const, memoizing the result and detecting dependency cycles.
    ///
    /// `stack` is the chain of consts currently being evaluated: a const whose initializer references another const
    /// recurses through here, and a name found `InProgress` is a cycle reported at that const's declaration span. A
    /// const that fails to evaluate returns `None` after its diagnostic has been pushed, so a dependent const's own
    /// evaluation stops rather than reporting the same failure again. The written annotation supplies only the
    /// frozen expected type here; whether it may be written at all is `check_and_resolve_const`'s question.
    pub(super) fn eval_const_by_name(&mut self, name: &str, stack: &mut Vec<String>) -> Option<ConstEvalResult> {
        if let Some(res) = self.const_eval_cache.get(name).cloned() {
            return Some(res);
        }

        let state = self
            .const_eval_state
            .get(name)
            .copied()
            .unwrap_or(ConstEvalState::NotStarted);
        match state {
            ConstEvalState::Done => return self.const_eval_cache.get(name).cloned(),
            ConstEvalState::InProgress => {
                // Cycle: stack + name
                let mut cycle = stack.clone();
                cycle.push(name.to_string());
                let cycle_str = cycle.join(" -> ");
                let span = self.const_decls.get(name).map(|(_, s)| *s).unwrap_or_default();
                self.errors.push(errors::const_dependency_cycle(&cycle_str, span));
                return None;
            }
            ConstEvalState::NotStarted => {}
        }

        let Some((decl, decl_span)) = self.const_decls.get(name).cloned() else {
            self.errors.push(errors::unknown_symbol(name, Span::default()));
            return None;
        };

        self.const_eval_state
            .insert(name.to_string(), ConstEvalState::InProgress);
        stack.push(name.to_string());

        // The evaluator only needs the frozen expectation; the declaration check (`check_and_resolve_const`) is
        // the one place an unhonorable annotation is reported.
        let expected = decl.ty.as_ref().map(|t| self.resolve_type_checked(t));
        let expected = expected.map(freeze_const_type);
        let result = self.eval_const_expr(&decl.value, expected.as_ref(), stack, decl_span);

        stack.pop();
        self.const_eval_state.insert(name.to_string(), ConstEvalState::Done);

        if let Some(res) = &result {
            self.const_eval_cache.insert(name.to_string(), res.clone());
        }

        result
    }

    /// Evaluate a const expression into the limited compile-time value domain used by declarations and attributes.
    pub(super) fn eval_const_expr(
        &mut self,
        expr: &Spanned<Expr>,
        expected: Option<&ResolvedType>,
        stack: &mut Vec<String>,
        decl_span: Span,
    ) -> Option<ConstEvalResult> {
        match &expr.node {
            Expr::Literal(lit) => self.eval_const_literal(lit, expected, expr.span),
            Expr::Ident(name) if self.const_decls.contains_key(name) => self.eval_const_by_name(name, stack),
            Expr::Ident(_) | Expr::Field(_, _) => self.eval_const_reference(expr),
            Expr::Paren(inner) => self.eval_const_expr(inner, expected, stack, decl_span),
            Expr::Tuple(items) => self.eval_const_tuple(items, expected, stack, decl_span),
            Expr::Unary(op, inner) => self.eval_const_unary(op, inner, expected, stack, decl_span, expr.span),
            Expr::Binary(left, op, right) => self.eval_const_binary(left, op, right, stack, decl_span, expr.span),
            Expr::List(items) => self.eval_const_list(items, expected, stack, decl_span, expr.span),
            Expr::Set(items) => self.eval_const_set(items, expected, stack, decl_span, expr.span),
            Expr::Dict(pairs) => self.eval_const_dict(pairs, expected, stack, decl_span, expr.span),

            Expr::Index(base, index) => self.eval_const_index(base, index, stack, decl_span, expr.span),
            Expr::Slice(base, slice) => self.eval_const_slice(base, slice, stack, decl_span, expr.span),
            Expr::Call(callee, type_args, args) if type_args.is_empty() => {
                self.eval_const_call(callee, args, expected, stack, decl_span, expr.span)
            }
            Expr::Constructor(name, args) if self.is_const_model_constructor_name(name) => {
                self.eval_const_model_constructor(name, args, expected, stack, decl_span, expr.span)
            }

            // Disallowed constructs for RFC 008 phase 1.
            Expr::Call(_, _, _)
            | Expr::MethodCall(_, _, _, _)
            | Expr::Partial(_)
            | Expr::Generator(_)
            | Expr::ListComp(_)
            | Expr::DictComp(_)
            | Expr::Match(_, _)
            | Expr::If(_)
            | Expr::Loop(_)
            | Expr::Closure(_, _)
            | Expr::Yield(_)
            | Expr::Range { .. }
            | Expr::Surface(_)
            | Expr::VocabBlock(_)
            | Expr::Embedded(_)
            | Expr::Try(_)
            | Expr::BracketCallee(_)
            | Expr::Constructor(_, _)
            | Expr::FString(_) => {
                self.errors.push(errors::const_expression_not_allowed(expr.span));
                None
            }
            Expr::SelfExpr => {
                self.errors.push(errors::const_self_not_allowed(expr.span));
                None
            }
        }
    }

    /// Resolve imported constants by their canonical declaration, using the type it supplies. Rust imports require
    /// admitted constant metadata before ordinary expression checking may retain a native value.
    fn eval_const_reference(&mut self, expr: &Spanned<Expr>) -> Option<ConstEvalResult> {
        let Some(segments) = crate::typechecker::collect::dotted_path_segments(&expr.node) else {
            self.errors.push(errors::const_expression_not_allowed(expr.span));
            return None;
        };
        let resolved = match self.resolve_qualified_name(&segments) {
            Ok(resolved) => resolved,
            Err(failure) => {
                self.report_namespace_resolution_failure(failure, expr.span);
                return None;
            }
        };
        let (ty, value) = match (resolved.kind, resolved.canonical) {
            (ResolvedNamespaceMemberKind::Symbol(SymbolKind::Variable(info)), Some(identity))
                if identity.kind == SemanticSourceTargetKind::Const =>
            {
                let value = self
                    .dependency_registry_consts
                    .get(&identity)
                    .and_then(|value| value.as_ref().ok())
                    .and_then(|value| imported_numeric_scalar(&info.ty, value));
                self.type_info.record_resolved_identity(expr.span, identity);
                (info.ty, value)
            }
            (ResolvedNamespaceMemberKind::Symbol(SymbolKind::RustItem(info)), _)
                if info.binding == RustImportBindingKind::FromImport =>
            {
                let metadata = info.metadata.or_else(|| self.rust_item_metadata_for_path(&info.path));
                let Some(metadata) = metadata else {
                    self.errors
                        .push(errors::const_rust_metadata_unavailable(&info.path, expr.span));
                    return None;
                };
                let RustItemKind::Constant { type_display } = &metadata.kind else {
                    self.errors
                        .push(errors::const_rust_item_not_constant(&info.path, expr.span));
                    return None;
                };
                if metadata.visibility == RustVisibility::Restricted {
                    self.errors
                        .push(errors::rust_item_not_public(&segments.join("."), &info.path, expr.span));
                    return None;
                }
                (
                    self.checked_rust_constant(expr.span, info.path.clone(), type_display, &info.path),
                    None,
                )
            }
            _ => {
                self.errors
                    .push(errors::const_non_const_name(&segments.join("."), expr.span));
                return None;
            }
        };
        Some(ConstEvalResult {
            ty,
            kind: ConstKind::RustNative,
            value,
            baked: None,
        })
    }

    /// Validate each tuple member at its own destination and keep their evaluated values in source order.
    pub(super) fn eval_const_tuple(
        &mut self,
        items: &[Spanned<Expr>],
        expected: Option<&ResolvedType>,
        stack: &mut Vec<String>,
        decl_span: Span,
    ) -> Option<ConstEvalResult> {
        let mut types = Vec::with_capacity(items.len());
        let mut baked = Some(Vec::with_capacity(items.len()));
        let mut kind = ConstKind::RustNative;
        let expected = expected
            .and_then(ResolvedType::tuple_elements)
            .filter(|types| types.len() == items.len());
        for (index, item) in items.iter().enumerate() {
            let mut result = self.eval_const_expr(item, expected.map(|types| &types[index]), stack, decl_span)?;
            result.retain_baked(&mut baked);
            types.push(result.ty);
            if result.kind == ConstKind::Frozen {
                kind = ConstKind::Frozen;
            }
        }
        Some(ConstEvalResult {
            ty: ResolvedType::Tuple(types),
            kind,
            value: None,
            baked: baked.map(|values| Arc::new(BakedConst::Sequence(values))),
        })
    }
}

/// Read a numeric scalar at its checked type. An integer snapshot only preserves its full value in the signed 64-bit
/// domain. Wider carriers still preserve zero because collecting an out-of-domain integer saturates away from zero.
fn imported_numeric_scalar(ty: &ResolvedType, value: &SemanticRegistryValue) -> Option<super::ConstValue> {
    match (numeric_ty_from_resolved(ty)?, value) {
        (NumericTy::Int, SemanticRegistryValue::Int(value)) => {
            let bounds = integer_bounds(super::numeric_type_id_for_compat(ty)?)?;
            let fits_snapshot = match bounds {
                IntegerBounds::Signed { maximum, .. } => i64::try_from(maximum).is_ok(),
                IntegerBounds::Unsigned { maximum } => i64::try_from(maximum).is_ok(),
            };
            (fits_snapshot || *value == 0).then_some(super::ConstValue::Int(*value))
        }
        (NumericTy::Float, value) => {
            let value = match value {
                SemanticRegistryValue::Float(value) => value.parse::<f64>().ok()?,
                SemanticRegistryValue::Int(value) => {
                    let magnitude = u128::from(value.unsigned_abs());
                    let rounded = if *ty == ResolvedType::Numeric(NumericTypeId::F32) {
                        f64::from(crate::numeric_conversions::nearest_f32(magnitude))
                    } else {
                        crate::numeric_conversions::nearest_f64(magnitude)
                    };
                    if *value < 0 { -rounded } else { rounded }
                }
                _ => return None,
            };
            let value = if *ty == ResolvedType::Numeric(NumericTypeId::F32) {
                f64::from(value as f32)
            } else {
                value
            };
            Some(super::ConstValue::Float(value))
        }
        _ => None,
    }
}
