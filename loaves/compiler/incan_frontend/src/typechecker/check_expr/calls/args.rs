//! Argument checking, binding, and shaped unpack helpers for call expressions.

use super::TypeChecker;
use crate::ast::{CallArg, DictEntry, Expr, ListEntry, Literal, ParamKind, Span, Spanned};
use crate::diagnostics::errors;
use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::FixedUnpackPlan;
use crate::typechecker::helpers::{collection_type_id, dict_ty, list_ty};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics::{self, NumericFamily};
use incan_semantics_core::CanonicalSymbolId;
use std::cell::OnceCell;
use std::collections::HashMap;

/// Select the narrow numeric bridge accepted while validating one call surface.
///
/// Ordinary Incan callables retain the global lossless-numeric rule. Checked C calls additionally admit the
/// ordinary `int` carrier for an exact integer ABI parameter; generated wrappers perform the corresponding
/// fallible conversion before crossing the foreign boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallArgumentCompatibility {
    Ordinary,
    CheckedCIntegerBridge,
}

/// Evidence contributed by one bound value after checking it against its parameter.
enum CallArgumentAdjustment {
    None,
    ExclusiveLend,
    ConstrainedScalarConversion,
}

/// Call-wide facts shared by each argument binding under one compatibility rule.
///
/// Keeping these facts together makes the selected compatibility rule explicit without widening the internal
/// validator's argument list as new checked call surfaces are added.
struct CallArgumentValidationContext<'a> {
    callee: &'a str,
    declaration: Option<&'a CanonicalSymbolId>,
    call_span: Span,
    compatibility: CallArgumentCompatibility,
}

/// A call signature's shape, shared by contextual expression checking and final binding.
pub(in crate::typechecker) struct CallParameterSlots<'params> {
    fixed: Vec<(usize, &'params CallableParam)>,
    positional: Vec<usize>,
    rest_positional: Option<&'params CallableParam>,
    rest_keyword: Option<&'params CallableParam>,
    named: OnceCell<HashMap<&'params str, usize>>,
    /// An external method alias may use only defaults its dependency publishes, never package-private presets.
    dependency_alias: bool,
}

impl<'params> CallParameterSlots<'params> {
    /// Index fixed slots and remember the first rest parameter of each kind. Preset slots remain name-addressable
    /// but do not consume positional arguments.
    pub(in crate::typechecker) fn new(params: &'params [CallableParam]) -> Self {
        let mut slots = Self {
            fixed: Vec::new(),
            positional: Vec::new(),
            rest_positional: None,
            rest_keyword: None,
            named: OnceCell::new(),
            dependency_alias: false,
        };
        for (index, param) in params.iter().enumerate() {
            if param.kind.is_fixed() {
                if param.kind.accepts_position() && !param.is_partial_preset {
                    slots.positional.push(slots.fixed.len());
                }
                slots.fixed.push((index, param));
            } else if param.kind == ParamKind::RestPositional {
                slots.rest_positional.get_or_insert(param);
            } else if param.kind == ParamKind::RestKeyword {
                slots.rest_keyword.get_or_insert(param);
            }
        }
        slots
    }

    /// Keep a dependency alias's omission refusal distinct from ordinary missing arguments.
    pub(super) fn with_dependency_alias(mut self, dependency_alias: bool) -> Self {
        self.dependency_alias = dependency_alias;
        self
    }

    /// Build the keyword index on the first named demand. If a checked recovery signature repeats a name,
    /// the first eligible slot in declaration order retains precedence.
    fn named_slot(&self, name: &str) -> Option<usize> {
        self.named
            .get_or_init(|| {
                let mut named = HashMap::new();
                for (index, (_, param)) in self.fixed.iter().enumerate() {
                    if param.kind.accepts_keyword()
                        && let Some(name) = param.name()
                    {
                        named.entry(name).or_insert(index);
                    }
                }
                named
            })
            .get(name)
            .copied()
    }

    /// Borrow the contextual parameter at this positional cursor or its rest carrier.
    pub(in crate::typechecker) fn positional_type(&self, cursor: usize) -> Option<&'params ResolvedType> {
        self.positional
            .get(cursor)
            .map(|&index| self.fixed[index].1)
            .or(self.rest_positional)
            .map(|param| &param.ty)
    }

    /// Borrow a named value's contextual parameter, including a keyword rest carrier for unknown names.
    pub(in crate::typechecker) fn keyword_type(&self, name: &str) -> Option<&'params ResolvedType> {
        self.named_slot(name)
            .map(|index| self.fixed[index].1)
            .or(self.rest_keyword)
            .map(|param| &param.ty)
    }
}

/// Per-call binding state shared by ordinary arguments and shaped unpack items. Parameter and source names are
/// borrowed; only the validator's existing slot, duplicate-name and cursor inventories are retained here.
struct CallArgumentBindings<'params, 'args, 'call> {
    slots: &'call CallParameterSlots<'params>,
    normal_bound_spans: Vec<Option<Span>>,
    named_seen: std::collections::HashMap<&'args str, Span>,
    positional_index: usize,
    unexpected_positional: usize,
    type_bindings: &'call mut std::collections::HashMap<String, ResolvedType>,
    context: CallArgumentValidationContext<'call>,
    /// Spans of owned arguments lent to an exclusive reference parameter, whose places need write access.
    exclusive_lends: Vec<Span>,
    /// Spans of every argument bound to an exclusive reference parameter, owned or already a reference.
    exclusive_slots: Vec<Span>,
    /// Whether a bound argument required a constrained scalar conversion for overload selection.
    constrained_scalar_conversion: bool,
}

impl<'params, 'args, 'call> CallArgumentBindings<'params, 'args, 'call> {
    /// Allocate the binding state for a prepared signature without rebuilding its slot indexes.
    fn new(
        slots: &'call CallParameterSlots<'params>,
        type_bindings: &'call mut std::collections::HashMap<String, ResolvedType>,
        context: CallArgumentValidationContext<'call>,
    ) -> Self {
        Self {
            slots,
            normal_bound_spans: vec![None; slots.fixed.len()],
            named_seen: std::collections::HashMap::new(),
            positional_index: 0,
            unexpected_positional: 0,
            type_bindings,
            context,
            exclusive_lends: Vec::new(),
            exclusive_slots: Vec::new(),
            constrained_scalar_conversion: false,
        }
    }

    /// Infer binders before checking one parameter's compatibility, retaining the selected call-local integer
    /// bridge and argument-adjustment behavior for both direct arguments and unpacked items.
    fn validate_parameter(
        &mut self,
        checker: &mut TypeChecker,
        index: usize,
        param: &CallableParam,
        actual: &ResolvedType,
        span: Span,
        expression: Option<&Spanned<Expr>>,
    ) {
        checker.infer_call_argument_type_param_bindings(&param.ty, actual, span, self.type_bindings);
        if let Some(expression) = expression
            && param.ty.stored_callable_signature().is_some()
        {
            let slot = param.name().unwrap_or("argument");
            let lends = self
                .context
                .declaration
                .is_some_and(|identity| checker.closure_parameter_only_called(identity, index));
            let admitted = if lends {
                checker.check_stored_callable_loan(expression, actual, &param.ty, slot)
            } else {
                checker.check_stored_callable(expression, actual, &param.ty, slot)
            };
            if admitted {
                return;
            }
        }
        match checker.emit_arg_type_mismatch_if_needed(
            self.context.callee,
            param.name(),
            &param.ty,
            param.surface_type_name.as_deref(),
            actual,
            span,
            expression,
            self.context.compatibility,
        ) {
            CallArgumentAdjustment::None => {}
            CallArgumentAdjustment::ExclusiveLend => self.exclusive_lends.push(span),
            CallArgumentAdjustment::ConstrainedScalarConversion => self.constrained_scalar_conversion = true,
        }
        if matches!(param.ty, ResolvedType::RefMut(_)) {
            self.exclusive_slots.push(span);
        }
    }

    /// Bind one positional value to the next non-preset slot or positional rest parameter. Rest values do not
    /// advance the fixed-slot cursor; surplus values are counted for the call-wide arity diagnostic.
    fn bind_positional(
        &mut self,
        checker: &mut TypeChecker,
        actual: &ResolvedType,
        span: Span,
        expression: Option<&Spanned<Expr>>,
    ) {
        if let Some(&normal_idx) = self.slots.positional.get(self.positional_index) {
            let (index, param) = self.slots.fixed[normal_idx];
            self.normal_bound_spans[normal_idx] = Some(span);
            self.validate_parameter(checker, index, param, actual, span, expression);
            self.positional_index += 1;
        } else if let Some(param) = self.slots.rest_positional {
            self.validate_parameter(checker, usize::MAX, param, actual, span, expression);
        } else {
            self.unexpected_positional += 1;
        }
    }

    /// Bind a named value after recording its source-name occurrence. A slot already bound emits its separate
    /// duplicate diagnostic and skips inference, preserving the distinction between name and slot collisions.
    fn bind_named(
        &mut self,
        checker: &mut TypeChecker,
        name: &'args str,
        name_span: Span,
        actual: &ResolvedType,
        value: &Spanned<Expr>,
    ) {
        if let Some(first_span) = self.named_seen.insert(name, name_span) {
            checker.errors.push(errors::duplicate_call_argument(
                self.context.callee,
                name,
                first_span,
                name_span,
            ));
        }
        if let Some(normal_idx) = self.slots.named_slot(name) {
            let (index, param) = self.slots.fixed[normal_idx];
            if let Some(first_span) = self.normal_bound_spans[normal_idx] {
                checker.errors.push(errors::duplicate_call_argument(
                    self.context.callee,
                    name,
                    first_span,
                    name_span,
                ));
                return;
            }
            self.normal_bound_spans[normal_idx] = Some(value.span);
            self.validate_parameter(checker, index, param, actual, value.span, Some(value));
        } else if let Some(param) = self.slots.rest_keyword {
            self.validate_parameter(checker, usize::MAX, param, actual, value.span, Some(value));
        } else {
            checker
                .errors
                .push(errors::unknown_keyword_argument(self.context.callee, name, name_span));
        }
    }

    /// Expand a statically shaped positional unpack before binding its items. Missing tuple facts retain the
    /// existing fallback expression checks; unshaped operands require the declared positional rest carrier.
    fn validate_positional_unpack(&mut self, checker: &mut TypeChecker, expr: &Spanned<Expr>, actual: &ResolvedType) {
        if let Some(items) = TypeChecker::shaped_positional_unpack_items(expr) {
            let fallback_item_types;
            let item_types = match actual {
                ResolvedType::Tuple(item_types) => item_types.as_slice(),
                _ => {
                    fallback_item_types = items.iter().map(|item| checker.check_expr(item)).collect::<Vec<_>>();
                    fallback_item_types.as_slice()
                }
            };
            checker.record_fixed_unpack_plan(expr.span, FixedUnpackPlan::Positional(item_types.to_vec()));
            for (item, item_ty) in items.iter().zip(item_types.iter()) {
                self.bind_positional(checker, item_ty, item.span, Some(item));
            }
        } else if let Some(item_types) = TypeChecker::shaped_positional_unpack_types(actual) {
            checker.record_fixed_unpack_plan(expr.span, FixedUnpackPlan::Positional(item_types.to_vec()));
            for item_ty in item_types {
                self.bind_positional(checker, item_ty, expr.span, None);
            }
        } else if let Some(param) = self.slots.rest_positional {
            let expected = list_ty(param.ty.clone());
            let expected_display = param.surface_type_name.as_ref().map(|name| format!("List[{name}]"));
            checker.infer_call_argument_type_param_bindings(&expected, actual, expr.span, self.type_bindings);
            checker.emit_arg_type_mismatch_if_needed(
                self.context.callee,
                param.name(),
                &expected,
                expected_display.as_deref(),
                actual,
                expr.span,
                Some(expr),
                self.context.compatibility,
            );
        } else {
            checker
                .errors
                .push(errors::call_unpack_without_rest(self.context.callee, "*", expr.span));
        }
    }

    /// Expand fixed keyword entries in source order, retaining key spans for name collisions and value spans for
    /// type checks. An unshaped mapping is compatible only with the declared keyword rest carrier.
    fn validate_keyword_unpack(
        &mut self,
        checker: &mut TypeChecker,
        expr: &'args Spanned<Expr>,
        actual: &ResolvedType,
    ) {
        if let Some(entries) = TypeChecker::shaped_keyword_unpack_entries(expr) {
            let fallback_value_types;
            let value_types = match actual {
                ResolvedType::Tuple(value_types) => value_types.as_slice(),
                _ => {
                    fallback_value_types = entries
                        .iter()
                        .map(|(_, value)| checker.check_expr(value))
                        .collect::<Vec<_>>();
                    fallback_value_types.as_slice()
                }
            };
            checker.record_fixed_unpack_plan(
                expr.span,
                FixedUnpackPlan::Keyword(
                    entries
                        .iter()
                        .filter_map(|(key, _)| TypeChecker::static_string_key(key).map(str::to_string))
                        .collect(),
                ),
            );
            for ((key, value), value_ty) in entries.iter().zip(value_types.iter()) {
                if let Some(name) = TypeChecker::static_string_key(key) {
                    self.bind_named(checker, name, key.span, value_ty, value);
                } else if let Some(param) = self.slots.rest_keyword {
                    self.validate_parameter(checker, usize::MAX, param, value_ty, value.span, Some(value));
                } else {
                    checker
                        .errors
                        .push(errors::call_unpack_without_rest(self.context.callee, "**", key.span));
                }
            }
        } else if let Some(param) = self.slots.rest_keyword {
            let expected = dict_ty(ResolvedType::Str, param.ty.clone());
            let expected_display = param
                .surface_type_name
                .as_ref()
                .map(|name| format!("Dict[Str, {name}]"));
            checker.infer_call_argument_type_param_bindings(&expected, actual, expr.span, self.type_bindings);
            checker.emit_arg_type_mismatch_if_needed(
                self.context.callee,
                param.name(),
                &expected,
                expected_display.as_deref(),
                actual,
                expr.span,
                Some(expr),
                self.context.compatibility,
            );
        } else {
            checker
                .errors
                .push(errors::call_unpack_without_rest(self.context.callee, "**", expr.span));
        }
    }

    /// Emit aggregate arity and missing-slot errors only after every argument has contributed its own diagnostics
    /// and binding facts. Required slots follow declaration order, including name-addressable preset positions.
    fn finish(self, checker: &mut TypeChecker) {
        if self.unexpected_positional > 0 {
            checker.errors.push(errors::builtin_arity(
                self.context.callee,
                self.slots.positional.len(),
                self.slots.positional.len() + self.unexpected_positional,
                self.context.call_span,
            ));
        }
        for (idx, (_, param)) in self.slots.fixed.iter().enumerate() {
            if self.normal_bound_spans[idx].is_none() && !param.has_default {
                let position;
                let name = match param.name() {
                    Some(name) => name,
                    None => {
                        position = (idx + 1).to_string();
                        &position
                    }
                };
                let error = if self.slots.dependency_alias {
                    errors::dependency_default_unavailable(self.context.callee, name, self.context.call_span)
                } else {
                    errors::missing_required_argument(self.context.callee, name, self.context.call_span)
                };
                checker.errors.push(error);
            }
        }
    }
}

impl TypeChecker {
    /// Infer a call argument's binders through the outer shared borrow already admitted by argument compatibility.
    /// A checked native slice view supplies the element only when the parameter expects a source list; other source
    /// values keep their source type. This adjustment belongs to argument binding rather than general type inference,
    /// where applying a borrow to a return type would change the checked contract.
    fn infer_call_argument_type_param_bindings(
        &self,
        expected: &ResolvedType,
        actual: &ResolvedType,
        span: Span,
        bindings: &mut std::collections::HashMap<String, ResolvedType>,
    ) {
        let native = self
            .type_info
            .rust
            .checked_calls
            .get(&span)
            .map(|call| &call.return_type)
            .filter(|ty| {
                matches!(ty, ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)
                    if matches!(inner.as_ref(), ResolvedType::Generic(base, _) if base == "[]"))
            });
        let expected = match expected {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)
                if !matches!(actual, ResolvedType::Ref(_) | ResolvedType::RefMut(_)) =>
            {
                inner
            }
            _ => expected,
        };
        let (native_expected, native_actual) = match (expected, native) {
            (
                ResolvedType::Ref(expected) | ResolvedType::RefMut(expected),
                Some(ResolvedType::Ref(actual) | ResolvedType::RefMut(actual)),
            ) => (expected.as_ref(), Some(actual.as_ref())),
            (_, Some(ResolvedType::Ref(actual) | ResolvedType::RefMut(actual))) => (expected, Some(actual.as_ref())),
            _ => (expected, None),
        };
        if let ResolvedType::Generic(expected_name, expected_arguments) = native_expected
            && collection_type_id(expected_name) == Some(CollectionTypeId::List)
            && let Some(ResolvedType::Generic(actual_name, actual_arguments)) = native_actual
            && actual_name == "[]"
            && let ([expected_element], [actual_element]) = (expected_arguments.as_slice(), actual_arguments.as_slice())
        {
            self.infer_type_param_bindings(expected_element, actual_element, bindings);
            return;
        }
        if let Some(signature) = expected.stored_callable_signature() {
            self.infer_type_param_bindings(
                signature,
                actual.stored_callable_signature().unwrap_or(actual),
                bindings,
            );
        } else {
            self.infer_type_param_bindings(expected, actual, bindings);
        }
    }

    /// Return the expression carried by a call argument.
    pub(in crate::typechecker::check_expr) fn call_arg_expr(arg: &CallArg) -> &Spanned<Expr> {
        match arg {
            CallArg::Positional(e)
            | CallArg::Named(_, e)
            | CallArg::PositionalUnpack(e)
            | CallArg::KeywordUnpack(e) => e,
        }
    }

    /// Return statically shaped positional unpack items for call binding.
    ///
    /// Fixed-parameter unpacking may only consume surface syntax whose arity is visible before lowering. Parentheses
    /// are transparent, while ordinary list variables remain unshaped and therefore rest-only.
    fn shaped_positional_unpack_items(expr: &Spanned<Expr>) -> Option<Vec<&Spanned<Expr>>> {
        match &expr.node {
            Expr::Tuple(items) => Some(items.iter().collect()),
            Expr::List(items) => items
                .iter()
                .map(|item| match item {
                    ListEntry::Element(value) => Some(value),
                    ListEntry::Spread(_) => None,
                })
                .collect(),
            Expr::Paren(inner) => Self::shaped_positional_unpack_items(inner),
            _ => None,
        }
    }

    /// Return the fixed positional item types for a tuple-typed unpack operand.
    fn shaped_positional_unpack_types(ty: &ResolvedType) -> Option<&[ResolvedType]> {
        match ty {
            ResolvedType::Tuple(items) => Some(items.as_slice()),
            ResolvedType::Generic(name, items)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Tuple) =>
            {
                Some(items.as_slice())
            }
            _ => None,
        }
    }

    /// Return statically shaped keyword unpack entries for call binding.
    ///
    /// The fixed-keyword path accepts inline dictionary literals only when every key is statically known. Dynamic-key
    /// dictionary literals stay on the existing rest-only path.
    fn shaped_keyword_unpack_entries(expr: &Spanned<Expr>) -> Option<Vec<(&Spanned<Expr>, &Spanned<Expr>)>> {
        match &expr.node {
            Expr::Dict(entries) => entries
                .iter()
                .map(|entry| match entry {
                    DictEntry::Pair(key, value) if Self::static_string_key(key).is_some() => Some((key, value)),
                    DictEntry::Pair(_, _) | DictEntry::Spread(_) => None,
                })
                .collect(),
            Expr::Paren(inner) => Self::shaped_keyword_unpack_entries(inner),
            _ => None,
        }
    }

    /// Extract a statically known string key from an inline keyword-unpack dictionary entry.
    fn static_string_key(expr: &Spanned<Expr>) -> Option<&str> {
        match &expr.node {
            Expr::Literal(Literal::String(key)) => Some(key.as_str()),
            Expr::Paren(inner) => Self::static_string_key(inner),
            _ => None,
        }
    }

    /// Check one argument once under the same call context for ordinary, numeric and unpacked arguments.
    pub(in crate::typechecker) fn check_call_argument_expression(
        &mut self,
        expression: &Spanned<Expr>,
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        self.call_argument_depth += 1;
        let ty = self.check_expr_with_expected(expression, expected);
        self.call_argument_depth -= 1;
        ty
    }

    /// Type-check all call arguments, including unpack arguments.
    pub(in crate::typechecker::check_expr) fn check_call_args(&mut self, args: &[CallArg]) {
        for arg in args {
            self.check_call_argument_expression(Self::call_arg_expr(arg), None);
        }
    }

    /// Type-check all call arguments and collect their resolved types.
    pub(in crate::typechecker::check_expr::calls) fn check_call_arg_types(
        &mut self,
        args: &[CallArg],
    ) -> Vec<ResolvedType> {
        args.iter()
            .map(|arg| self.check_call_argument_expression(Self::call_arg_expr(arg), None))
            .collect()
    }

    /// Type-check call arguments against a generic callee's parameters, each closure argument after the others, so a
    /// closure written for a parameter whose function type names one of the callee's type parameters takes the types
    /// the other arguments bind them to: `apply_twice((x) => x + 1, 3)` for `apply_twice[T](f: (T) -> T, value: T)`
    /// checks `x` as `int`.
    ///
    /// `bindings` are the type parameters the call already fixes (brackets, the expected result). A call with an
    /// unpacked argument, or whose closures leave no type parameter open, is checked in order by
    /// [`Self::check_call_arg_types_for_params`].
    pub(super) fn check_call_arg_types_binding_closures_last(
        &mut self,
        args: &[CallArg],
        params: &CallParameterSlots<'_>,
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Vec<ResolvedType> {
        let Some(slots) = Self::call_arg_parameter_slots(args, params) else {
            return self.check_call_arg_types_for_slots(args, params);
        };
        let is_closure = |arg: &CallArg| matches!(Self::call_arg_expr(arg).node, Expr::Closure(_, _));
        let open_closure = args
            .iter()
            .zip(&slots)
            .any(|(arg, slot)| is_closure(arg) && slot.is_some_and(Self::mentions_type_variable));
        if !open_closure {
            return self.check_call_arg_types_for_slots(args, params);
        }
        let mut bindings = bindings.clone();
        let mut arg_types = vec![ResolvedType::Unknown; args.len()];
        for (index, (arg, slot)) in args.iter().zip(&slots).enumerate() {
            if is_closure(arg) {
                continue;
            }
            let ty = self.check_call_argument_expression(Self::call_arg_expr(arg), *slot);
            if let Some(slot) = slot {
                self.infer_type_param_bindings(slot, &ty, &mut bindings);
            }
            arg_types[index] = ty;
        }
        for (index, (arg, slot)) in args.iter().zip(&slots).enumerate() {
            if !is_closure(arg) {
                continue;
            }
            let expected = slot.map(|slot| crate::resolved_type_subst::substitute_resolved_type(slot, &bindings));
            arg_types[index] = self.check_call_argument_expression(Self::call_arg_expr(arg), expected.as_ref());
        }
        arg_types
    }

    /// Borrow the parameter type of each ordinary argument in call order. An unpacked argument requires
    /// the full contextual binder, which handles the syntax and type shapes of individual unpacked values.
    fn call_arg_parameter_slots<'params>(
        args: &[CallArg],
        slots: &CallParameterSlots<'params>,
    ) -> Option<Vec<Option<&'params ResolvedType>>> {
        let mut positional_index = 0;
        args.iter()
            .map(|arg| match arg {
                CallArg::Positional(_) => {
                    let ty = slots.positional_type(positional_index);
                    positional_index += 1;
                    Some(ty)
                }
                CallArg::Named(name, _) => Some(slots.keyword_type(&name.node)),
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => None,
            })
            .collect()
    }

    /// Return whether a type names a type variable anywhere in its structure.
    fn mentions_type_variable(ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::TypeVar(_) => true,
            ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => args.iter().any(Self::mentions_type_variable),
            ResolvedType::Function(params, ret) => {
                params.iter().any(|param| Self::mentions_type_variable(&param.ty)) || Self::mentions_type_variable(ret)
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => Self::mentions_type_variable(inner),
            ResolvedType::FrozenDict(key, value) => {
                Self::mentions_type_variable(key) || Self::mentions_type_variable(value)
            }
            _ => false,
        }
    }

    /// Type-check call arguments while threading parameter types into contextual-expression checks when available.
    pub(in crate::typechecker::check_expr) fn check_call_arg_types_for_params(
        &mut self,
        args: &[CallArg],
        params: &[CallableParam],
    ) -> Vec<ResolvedType> {
        self.check_call_arg_types_for_slots(args, &CallParameterSlots::new(params))
    }

    /// Contextually check ordinary arguments and individual fixed unpack values using one prepared signature.
    pub(super) fn check_call_arg_types_for_slots(
        &mut self,
        args: &[CallArg],
        slots: &CallParameterSlots<'_>,
    ) -> Vec<ResolvedType> {
        let mut positional_index = 0usize;

        let mut arg_types = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                CallArg::Positional(expr) => {
                    let expected = slots.positional_type(positional_index);
                    positional_index += 1;
                    arg_types.push(self.check_call_argument_expression(expr, expected));
                }
                CallArg::Named(name, expr) => {
                    let expected = slots.keyword_type(&name.node);
                    arg_types.push(self.check_call_argument_expression(expr, expected));
                }
                CallArg::PositionalUnpack(expr) => {
                    if let Some(items) = Self::shaped_positional_unpack_items(expr) {
                        let mut item_types = Vec::with_capacity(items.len());
                        for item in items {
                            let expected = slots.positional_type(positional_index);
                            if positional_index < slots.positional.len() {
                                positional_index += 1;
                            }
                            item_types.push(self.check_call_argument_expression(item, expected));
                        }
                        let plan_item_types = item_types.clone();
                        let ty = ResolvedType::Tuple(item_types);
                        self.record_expr_type(expr.span, ty.clone());
                        self.record_fixed_unpack_plan(expr.span, FixedUnpackPlan::Positional(plan_item_types));
                        arg_types.push(ty);
                    } else {
                        let expected = slots.rest_positional.map(|param| list_ty(param.ty.clone()));
                        let ty = self.check_call_argument_expression(expr, expected.as_ref());
                        if let Some(item_types) = Self::shaped_positional_unpack_types(&ty) {
                            self.record_fixed_unpack_plan(expr.span, FixedUnpackPlan::Positional(item_types.to_vec()));
                        }
                        arg_types.push(ty);
                    }
                }
                CallArg::KeywordUnpack(expr) => {
                    if let Some(entries) = Self::shaped_keyword_unpack_entries(expr) {
                        let mut value_types = Vec::with_capacity(entries.len());
                        for (key, value) in &entries {
                            self.call_argument_depth += 1;
                            self.check_expr(key);
                            self.call_argument_depth -= 1;
                            let expected = Self::static_string_key(key).and_then(|name| slots.keyword_type(name));
                            value_types.push(self.check_call_argument_expression(value, expected));
                        }
                        let value_ty = value_types.first().cloned().unwrap_or(ResolvedType::Unknown);
                        self.record_expr_type(expr.span, dict_ty(ResolvedType::Str, value_ty));
                        self.record_fixed_unpack_plan(
                            expr.span,
                            FixedUnpackPlan::Keyword(
                                entries
                                    .iter()
                                    .filter_map(|(key, _)| Self::static_string_key(key).map(str::to_string))
                                    .collect(),
                            ),
                        );
                        arg_types.push(ResolvedType::Tuple(value_types));
                    } else {
                        let expected = slots
                            .rest_keyword
                            .map(|param| dict_ty(ResolvedType::Str, param.ty.clone()));
                        arg_types.push(self.check_call_argument_expression(expr, expected.as_ref()));
                    }
                }
            }
        }
        arg_types
    }

    /// Validate call arguments against callable parameters, including rest captures and statically shaped unpacking.
    pub(in crate::typechecker) fn validate_callable_arg_bindings(
        &mut self,
        callee: &str,
        params: &[CallableParam],
        args: &[CallArg],
        arg_types: &[ResolvedType],
        type_bindings: &mut std::collections::HashMap<String, ResolvedType>,
        call_span: Span,
    ) {
        self.validate_declared_callable_arg_bindings((callee, None), params, args, arg_types, type_bindings, call_span);
    }

    /// Validate argument storage with the selected declaration's call-only parameter evidence. Return whether any
    /// bound value needed a constrained scalar conversion.
    pub(in crate::typechecker) fn validate_declared_callable_arg_bindings(
        &mut self,
        (callee, declaration): (&str, Option<&CanonicalSymbolId>),
        params: &[CallableParam],
        args: &[CallArg],
        arg_types: &[ResolvedType],
        type_bindings: &mut std::collections::HashMap<String, ResolvedType>,
        call_span: Span,
    ) -> bool {
        self.validate_declared_callable_arg_slots(
            (callee, declaration),
            &CallParameterSlots::new(params),
            args,
            arg_types,
            type_bindings,
            call_span,
        )
    }

    /// Validate the values against the same slots used for contextual argument checks, keeping scalar ranking local
    /// to the selected declaration and candidate.
    pub(super) fn validate_declared_callable_arg_slots(
        &mut self,
        (callee, declaration): (&str, Option<&CanonicalSymbolId>),
        slots: &CallParameterSlots<'_>,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        type_bindings: &mut std::collections::HashMap<String, ResolvedType>,
        call_span: Span,
    ) -> bool {
        self.validate_callable_arg_bindings_with_compatibility(
            slots,
            args,
            arg_types,
            type_bindings,
            CallArgumentValidationContext {
                callee,
                declaration,
                call_span,
                compatibility: CallArgumentCompatibility::Ordinary,
            },
        )
    }

    /// Validate a checked C call while admitting the bounded ordinary-integer bridge for exact ABI integers.
    pub(super) fn validate_checked_c_callable_arg_slots(
        &mut self,
        callee: &str,
        slots: &CallParameterSlots<'_>,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        type_bindings: &mut std::collections::HashMap<String, ResolvedType>,
        call_span: Span,
    ) {
        self.validate_callable_arg_bindings_with_compatibility(
            slots,
            args,
            arg_types,
            type_bindings,
            CallArgumentValidationContext {
                callee,
                declaration: None,
                call_span,
                compatibility: CallArgumentCompatibility::CheckedCIntegerBridge,
            },
        );
    }

    /// Validate the arguments under one compatibility rule and retain their constrained scalar ranking evidence.
    fn validate_callable_arg_bindings_with_compatibility(
        &mut self,
        slots: &CallParameterSlots<'_>,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        type_bindings: &mut std::collections::HashMap<String, ResolvedType>,
        context: CallArgumentValidationContext<'_>,
    ) -> bool {
        for parameter in slots.rest_positional.into_iter().chain(slots.rest_keyword) {
            self.refuse_rest_input_ownership(&parameter.ty, context.call_span);
        }
        let context_callee = context.callee;
        let mut bindings = CallArgumentBindings::new(slots, type_bindings, context);
        for (arg, arg_ty) in args.iter().zip(arg_types.iter()) {
            match arg {
                CallArg::Positional(value) => bindings.bind_positional(self, arg_ty, value.span, Some(value)),
                CallArg::PositionalUnpack(_) => {
                    bindings.validate_positional_unpack(self, Self::call_arg_expr(arg), arg_ty);
                }
                CallArg::Named(name, value) => {
                    bindings.bind_named(self, name.node.as_str(), name.span, arg_ty, value);
                }
                CallArg::KeywordUnpack(_) => {
                    bindings.validate_keyword_unpack(self, Self::call_arg_expr(arg), arg_ty);
                }
            }
        }
        let lends = std::mem::take(&mut bindings.exclusive_lends);
        let exclusive_slots = std::mem::take(&mut bindings.exclusive_slots);
        let constrained_scalar_conversion = bindings.constrained_scalar_conversion;
        bindings.finish(self);
        for arg in args {
            let argument = Self::call_arg_expr(arg);
            if !matches!(arg, CallArg::Positional(_) | CallArg::Named(..)) {
                continue;
            }
            if lends.contains(&argument.span) {
                self.require_exclusive_lend(argument, context_callee);
            }
            // A place lent to an exclusive borrow outside the whole-body proof still has its loan conflicts checked.
            if exclusive_slots.contains(&argument.span) && Self::written_place_root(argument).is_some() {
                self.note_native_borrow_body();
            }
        }
        constrained_scalar_conversion
    }

    /// Validate a source call argument, retaining metadata-selected dereferences and owned target materialization at
    /// this boundary. An owned value at a shared parameter is borrowed by Body IR's retained parameter contract;
    /// assignment compatibility does not acquire these adjustments. RFC 017 coercions stay scoped to this span.
    #[allow(clippy::too_many_arguments)] // A shaped unpack can supply a span without a source expression.
    fn emit_arg_type_mismatch_if_needed(
        &mut self,
        callee: &str,
        parameter: Option<&str>,
        expected: &ResolvedType,
        expected_display: Option<&str>,
        actual: &ResolvedType,
        span: Span,
        expression: Option<&Spanned<Expr>>,
        compatibility: CallArgumentCompatibility,
    ) -> CallArgumentAdjustment {
        // ---- Native argument adjustments ----
        if self.retain_argument_dereferences(actual, expected, span).is_some() {
            return CallArgumentAdjustment::None;
        }

        // ---- Source compatibility ----
        // An owned value is lent to a reference parameter (RFC 164 shape B1): shared to `&T` (`Borrowed[T]`), and
        // exclusively to `&mut T` (`BorrowedMut[T]`), whose place the caller then checks for write access.
        let owned = !matches!(actual, ResolvedType::Ref(_) | ResolvedType::RefMut(_));
        let lends = owned && matches!(expected, ResolvedType::RefMut(inner) if self.types_compatible(actual, inner));
        let compatible = match expected {
            ResolvedType::Ref(inner) if owned => self.types_compatible(actual, inner),
            ResolvedType::RefMut(_) if lends => true,
            _ => self.types_compatible(actual, expected),
        };

        // ---- Owned use of a borrowed value (RFC 164) ----
        if compatible && self.refuse_borrowed_value_without_clone(actual, expected, span) {
            return CallArgumentAdjustment::None;
        }

        // ---- A shared lend of a Callable that changes its state ----
        // A `mut` Callable is called through exclusive access, which a `Borrowed[Callable[...]]` never gives.
        if compatible
            && owned
            && matches!(expected, ResolvedType::Ref(inner) if inner.stored_callable_signature().is_some())
            && actual.stored_callable_requires_mut()
        {
            let argument = expression.and_then(Self::written_place_root).unwrap_or("the argument");
            self.errors
                .push(errors::mutable_callable_lent_shared(argument, callee, parameter, span));
            return CallArgumentAdjustment::None;
        }

        // ---- Boundary coercions and refusal ----
        if !compatible
            && !(compatibility == CallArgumentCompatibility::CheckedCIntegerBridge
                && Self::checked_c_integer_bridge_compatible(actual, expected))
        {
            if let Some(constrained_scalar) =
                self.record_validated_newtype_argument_coercion(actual, expected, span, expression)
            {
                return if constrained_scalar {
                    CallArgumentAdjustment::ConstrainedScalarConversion
                } else {
                    CallArgumentAdjustment::None
                };
            }
            let (expected_text, actual_text) = self.diagnostic_argument_types(expected, actual, expected_display);
            let error = errors::call_argument_type_mismatch(callee, parameter, &expected_text, &actual_text, span);
            let error = self.explain_callable_default(error, expected, actual, expression);
            self.errors.push(error);
        }
        if lends {
            CallArgumentAdjustment::ExclusiveLend
        } else {
            CallArgumentAdjustment::None
        }
    }

    /// RFC 164: an owned place lent to a `&mut T` (`BorrowedMut[T]`) parameter needs the write access a write through
    /// it would: a binding declared without `mut`, or a place under a plain `self`, is refused there, and lending a
    /// caller-visible `mut` parameter counts as a change to it.
    fn require_exclusive_lend(&mut self, argument: &Spanned<Expr>, callee: &str) {
        self.refuse_write_through_read_only_binding(argument, argument.span);
        if let Some(place) = Self::self_rooted_place(argument) {
            self.reject_write_through_immutable_self(
                &place,
                crate::diagnostics::errors::SelfMutation::MutatingCall { callee },
                argument.span,
            );
        }
        self.note_mut_param_exclusive_use(argument);
    }

    /// Return whether an ordinary Incan integer may cross one checked C integer boundary.
    ///
    /// This deliberately does not make numeric narrowing generally compatible. The checked C emitter owns the only
    /// conversion and uses `TryInto`, so a negative or out-of-range value fails before the foreign call begins.
    pub(in crate::typechecker::check_expr) fn checked_c_integer_bridge_compatible(
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> bool {
        matches!(actual, ResolvedType::Int)
            && matches!(expected, ResolvedType::Numeric(id) if matches!(
                numerics::info_for(*id).family,
                NumericFamily::SignedInteger | NumericFamily::UnsignedInteger
            ))
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
