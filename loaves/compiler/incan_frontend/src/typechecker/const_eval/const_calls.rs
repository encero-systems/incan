//! Const calls, newtype constants, model constructors and literals.

use super::{
    Arc, BTreeMap, BakedConst, CallArg, CompileError, ConstEvalResult, ConstKind, ConstValue, Expr, Literal,
    PartialPresetRef, PartialProjectionTargetKind, ResolvedType, Span, Spanned, TypeChecker, TypeInfo, errors,
    frozen_bytes_ty, frozen_str_ty, merge_named_partial_args,
};

use crate::ast::IntLiteral;
use incan_lang::lang::types::numerics::{NumericTypeId, as_str as numeric_name};
use incan_lang::numeric_values::{IntegerBounds, integer_bounds};
use incan_semantics_core::body_ir::TypedNumericConstant;

impl TypeChecker {
    /// Validate a const model, partial constructor or numeric newtype call without explicit type arguments.
    pub(super) fn eval_const_call(
        &mut self,
        callee: &Spanned<Expr>,
        args: &[CallArg],
        expected: Option<&ResolvedType>,
        stack: &mut Vec<String>,
        decl_span: Span,
        span: Span,
    ) -> Option<ConstEvalResult> {
        if let Expr::Ident(name) = &callee.node
            && self.is_const_model_constructor_name(name)
        {
            return self.eval_const_model_constructor(name, args, expected, stack, decl_span, span);
        }
        if let Expr::Ident(name) = &callee.node
            && let Some(result) = self.eval_const_partial_constructor_call(name, args, expected, stack, decl_span, span)
        {
            return Some(result);
        }
        let Expr::Ident(name) = &callee.node else {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        };
        self.eval_const_newtype(name, args, stack, decl_span, span)
    }

    /// Validate one raw exact-width newtype construction and retain its payload under the canonical owner.
    fn eval_const_newtype(
        &mut self,
        name: &str,
        args: &[CallArg],
        stack: &mut Vec<String>,
        decl_span: Span,
        span: Span,
    ) -> Option<ConstEvalResult> {
        let Some(TypeInfo::Newtype(newtype)) = self.lookup_type_info(name) else {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        };
        let Some(owner) = self.named_type_reference_identity(name) else {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        };
        if let Some(hook) = self.validated_newtype_ctor(&owner, newtype) {
            self.errors
                .push(errors::const_newtype_requires_validation(name, &hook, span));
            return None;
        }
        if !newtype.constraints.is_empty() || !newtype.type_params.is_empty() {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        }
        let underlying = newtype.underlying.clone();
        let Some(kind) = super::numeric_type_id_for_compat(&underlying) else {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        };
        let Some(bounds) = integer_bounds(kind) else {
            self.errors.push(errors::const_expression_not_allowed(span));
            return None;
        };
        let [CallArg::Positional(arg)] = args else {
            self.errors.push(errors::newtype_constructor_shape(name, span));
            return None;
        };
        let result = self.eval_const_expr(arg, Some(&underlying), stack, decl_span)?;
        if result.ty != underlying && !matches!(&result.ty, ResolvedType::Int) {
            self.errors.push(errors::type_mismatch(
                &self.diagnostic_type(&underlying),
                &self.diagnostic_type(&result.ty),
                arg.span,
            ));
            return None;
        }
        let Some((magnitude, negative)) = const_integer_parts(&result) else {
            self.errors
                .push(errors::const_newtype_integer_not_known(name, arg.span));
            return None;
        };
        let Some(value) = exact_integer(kind, bounds, magnitude, negative) else {
            self.errors
                .push(errors::const_newtype_integer_out_of_range(numeric_name(kind), arg.span));
            return None;
        };
        Some(ConstEvalResult {
            ty: ResolvedType::Named(name.to_string()),
            kind: ConstKind::RustNative,
            value: None,
            baked: Some(Arc::new(BakedConst::Newtype(owner, value))),
        })
    }

    /// Return whether a name resolves to a model constructor that can be considered for const literal validation.
    pub(super) fn is_const_model_constructor_name(&self, name: &str) -> bool {
        self.lookup_type_info(name)
            .is_some_and(|info| matches!(info, TypeInfo::Model(_)))
    }

    /// Evaluate a model-constructor partial call inside a const initializer.
    pub(super) fn eval_const_partial_constructor_call(
        &mut self,
        callee_name: &str,
        args: &[CallArg],
        expected: Option<&ResolvedType>,
        stack: &mut Vec<String>,
        decl_span: Span,
        call_span: Span,
    ) -> Option<ConstEvalResult> {
        let projection = self.type_info.partial_projection(callee_name)?.clone();
        if projection.target_kind != PartialProjectionTargetKind::ModelConstructor {
            return None;
        }
        let target_name = projection.target_path.last()?;
        let merged_args = merge_named_partial_args(
            projection.presets.iter().map(|preset| PartialPresetRef {
                name: preset.name.as_str(),
                value: &preset.value,
            }),
            args,
        )?;
        self.eval_const_model_constructor(target_name, &merged_args, expected, stack, decl_span, call_span)
    }

    /// Evaluate a model constructor in a const initializer.
    ///
    /// This keeps `const` model literals declaration-safe: every provided field must itself be const-evaluable, all
    /// required fields must be explicit, and omitted defaults are rejected because model defaults are ordinary runtime
    /// expressions rather than const metadata.
    pub(super) fn eval_const_model_constructor(
        &mut self,
        type_name: &str,
        args: &[CallArg],
        expected: Option<&ResolvedType>,
        stack: &mut Vec<String>,
        decl_span: Span,
        call_span: Span,
    ) -> Option<ConstEvalResult> {
        if let Some(expected_ty) = expected
            && !matches!(expected_ty, ResolvedType::Named(name) if name == type_name)
            && !matches!(expected_ty, ResolvedType::Unknown)
        {
            return Some(ConstEvalResult {
                ty: ResolvedType::Named(type_name.to_string()),
                kind: ConstKind::RustNative,
                value: None,
                baked: None,
            });
        }

        let Some(TypeInfo::Model(model)) = self.lookup_type_info(type_name).cloned() else {
            self.errors.push(errors::const_expression_not_allowed(call_span));
            return None;
        };

        let mut provided = std::collections::HashSet::new();
        let mut baked = Some(BTreeMap::new());
        let mut result_kind = ConstKind::RustNative;
        let mut had_error = false;

        for arg in args {
            let CallArg::Named(field_name, value) = arg else {
                self.errors
                    .push(errors::positional_constructor_args_not_supported(type_name, call_span));
                had_error = true;
                continue;
            };

            let Some((canonical_name, field_info)) = Self::resolve_const_model_field(&model.fields, &field_name.node)
            else {
                self.eval_const_expr(value, None, stack, decl_span);
                self.errors
                    .push(errors::missing_field(type_name, &field_name.node, field_name.span));
                had_error = true;
                continue;
            };

            if !provided.insert(canonical_name.clone()) {
                self.errors.push(errors::duplicate_field_in_call(
                    type_name,
                    canonical_name.as_str(),
                    value.span,
                ));
                had_error = true;
                continue;
            }

            let Some(mut field_result) = self.eval_const_expr(value, Some(&field_info.ty), stack, decl_span) else {
                had_error = true;
                continue;
            };
            if field_result.kind == ConstKind::Frozen {
                result_kind = ConstKind::Frozen;
            }

            if field_result.ty != field_info.ty {
                match self.const_numeric_value_checked_against_numeric_expected(&field_result, &field_info.ty, value) {
                    Some(true) => {}
                    Some(false) => had_error = true,
                    None if self.types_compatible(&field_result.ty, &field_info.ty) => {}
                    None => {
                        self.errors.push(errors::field_type_mismatch(
                            &field_name.node,
                            &self.diagnostic_type(&field_info.ty),
                            &self.diagnostic_type(&field_result.ty),
                            field_name.span,
                        ));
                        had_error = true;
                    }
                }
            }
            if let Some(fields) = &mut baked {
                if let Some(field_value) = field_result.take_baked() {
                    fields.insert(canonical_name, field_value);
                } else {
                    baked = None;
                }
            }
        }

        let complete = self.check_const_constructor_field_coverage(type_name, &model.fields, &provided, call_span);
        if had_error || !complete {
            return None;
        }

        Some(ConstEvalResult {
            ty: ResolvedType::Named(type_name.to_string()),
            kind: result_kind,
            value: None,
            baked: self
                .named_type_reference_identity(type_name)
                .zip(baked)
                .map(|(owner, fields)| Arc::new(BakedConst::Model(owner, fields))),
        })
    }

    /// Require every const model field explicitly. Report omitted runtime defaults separately from required fields.
    fn check_const_constructor_field_coverage(
        &mut self,
        type_name: &str,
        fields: &std::collections::HashMap<String, crate::symbols::FieldInfo>,
        provided: &std::collections::HashSet<String>,
        call_span: Span,
    ) -> bool {
        let mut complete = true;
        for (field_name, field_info) in fields {
            if provided.contains(field_name) {
                continue;
            }
            if field_info.has_default {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Const model constructor '{}' must provide field '{}' explicitly; model defaults are not evaluated in const initializers",
                        type_name, field_name
                    ),
                    call_span,
                ));
            } else {
                self.errors.push(errors::missing_required_constructor_field(
                    type_name, field_name, call_span,
                ));
            }
            complete = false;
        }
        complete
    }

    /// Resolve a model constructor field by canonical source name or model alias.
    pub(super) fn resolve_const_model_field<'a>(
        fields: &'a std::collections::HashMap<String, crate::symbols::FieldInfo>,
        field_name: &str,
    ) -> Option<(String, &'a crate::symbols::FieldInfo)> {
        fields
            .get(field_name)
            .map(|info| (field_name.to_string(), info))
            .or_else(|| {
                fields
                    .iter()
                    .find(|(_, info)| info.alias.as_deref() == Some(field_name))
                    .map(|(name, info)| (name.clone(), info))
            })
    }

    /// Validate the literal's suffix before storing its value. The evaluator's signed 64-bit payload is independent
    /// of the source type, and wide literals keep their exact magnitude for aggregate storage.
    pub(super) fn eval_const_integer_literal(
        &mut self,
        literal: &IntLiteral,
        negative: bool,
        expected: Option<&ResolvedType>,
        span: Span,
    ) -> Option<ConstEvalResult> {
        let errors = self.errors.len();
        let value = literal
            .signed_value(negative)
            .and_then(|value| i64::try_from(value).ok())
            .map(ConstValue::Int);
        let ty = match literal.suffix {
            Some(_) => self.check_suffixed_int_literal(literal, negative, span),
            None if value.is_some() => ResolvedType::Int,
            None => expected
                .filter(|ty| super::numeric_type_id_for_compat(ty).is_some())
                .cloned()
                .unwrap_or(ResolvedType::Int),
        };
        let baked = value
            .is_none()
            .then(|| Arc::new(BakedConst::WideInteger(literal.magnitude, negative)));
        (self.errors.len() == errors).then_some(ConstEvalResult {
            ty,
            kind: ConstKind::RustNative,
            value,
            baked,
        })
    }

    /// Evaluate a literal in a const context, optionally checking it against an expected type.
    pub(super) fn eval_const_literal(
        &mut self,
        lit: &Literal,
        expected: Option<&ResolvedType>,
        span: Span,
    ) -> Option<ConstEvalResult> {
        let errors = self.errors.len();
        let result = match lit {
            Literal::Int(il) => return self.eval_const_integer_literal(il, false, expected, span),
            Literal::Float(f) => {
                let ty = self.check_suffixed_float_literal(f, span);
                let value = if ty == ResolvedType::Numeric(incan_lang::lang::types::numerics::NumericTypeId::F32) {
                    f64::from(f.value as f32)
                } else {
                    f.value
                };
                ConstEvalResult {
                    ty,
                    kind: ConstKind::RustNative,
                    value: Some(ConstValue::Float(value)),
                    baked: None,
                }
            }
            Literal::Decimal(_) => ConstEvalResult {
                ty: ResolvedType::Unknown,
                kind: ConstKind::RustNative,
                value: None,
                baked: None,
            },
            Literal::Bool(b) => ConstEvalResult {
                ty: ResolvedType::Bool,
                kind: ConstKind::RustNative,
                value: Some(ConstValue::Bool(*b)),
                baked: None,
            },
            Literal::String(s) => ConstEvalResult {
                ty: frozen_str_ty(),
                kind: ConstKind::Frozen,
                value: Some(ConstValue::FrozenStr(s.clone())),
                baked: None,
            },
            Literal::Bytes(b) => ConstEvalResult {
                ty: frozen_bytes_ty(),
                kind: ConstKind::Frozen,
                value: Some(ConstValue::FrozenBytes(b.clone())),
                baked: None,
            },
            Literal::None => {
                let Some(ty) = expected.filter(|ty| !matches!(ty, ResolvedType::Unknown)) else {
                    self.errors.push(errors::const_none_type_inference(span));
                    return None;
                };
                if ty.option_inner_type().is_none() {
                    self.errors
                        .push(errors::const_none_requires_option(&self.diagnostic_type(ty), span));
                    return None;
                }
                ConstEvalResult {
                    ty: ty.clone(),
                    kind: ConstKind::RustNative,
                    value: None,
                    baked: Some(Arc::new(BakedConst::None)),
                }
            }
        };
        (self.errors.len() == errors).then_some(result)
    }
}

/// Read the full exact integer retained by literal or scalar evaluation.
fn const_integer_parts(result: &ConstEvalResult) -> Option<(u128, bool)> {
    if let Some(ConstValue::Int(value)) = result.baked_scalar() {
        return Some((u128::from(value.unsigned_abs()), *value < 0));
    }
    match result.baked.as_deref()? {
        BakedConst::WideInteger(magnitude, negative) => Some((*magnitude, *negative)),
        _ => None,
    }
}

/// Convert the evaluated sign and magnitude only after validating the exact destination bounds.
fn exact_integer(
    kind: NumericTypeId,
    bounds: IntegerBounds,
    magnitude: u128,
    negative: bool,
) -> Option<TypedNumericConstant> {
    match bounds {
        IntegerBounds::Signed { minimum, maximum } => {
            let value = if negative && magnitude == i128::MIN.unsigned_abs() {
                i128::MIN
            } else {
                let signed = i128::try_from(magnitude).ok()?;
                if negative { -signed } else { signed }
            };
            (minimum..=maximum)
                .contains(&value)
                .then_some(TypedNumericConstant::Signed { kind, value })
        }
        IntegerBounds::Unsigned { maximum } if !negative && magnitude <= maximum => {
            Some(TypedNumericConstant::Unsigned { kind, value: magnitude })
        }
        _ => None,
    }
}
