//! Input and result contracts of the numeric builtins `sum`, `abs`, `range`, `int` and `float`.
//!
//! `sum` returns its elements' numeric type and `abs` its operand's, so every numeric type the language defines has a
//! result; a refused form names the form that works and never suggests a conversion that loses a value.

use super::TypeChecker;
use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::diagnostics::errors;
use crate::symbols::ResolvedType;
use crate::typechecker::check_expr::is_decimal_type;
use crate::typechecker::helpers::{collection_type_id, list_ty};
use crate::typechecker::numeric_type_id_for_compat;
use incan_lang::lang::builtins::BuiltinFnId;
use incan_lang::lang::surface::types::RANGE_TYPE_NAME;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics::NumericTypeId;
use incan_lang::numeric_values::numeric_type_losslessly_widens_to;

/// The decimal refusal shared by `sum` and `abs`: the reference defines no decimal arithmetic.
const DECIMAL_ARITHMETIC_HINT: &str =
    "The language defines no arithmetic on decimal values; compare decimal values or keep them as they are.";

impl TypeChecker {
    /// Sum the numeric elements of a list, set, dictionary's keys, frozen collection, range or generator.
    ///
    /// The result is the element type, and a `bool` element counts as `int`.
    pub(super) fn check_builtin_sum(&mut self, name: &str, args: &[CallArg], span: Span) -> ResolvedType {
        if args.len() != 1 {
            self.check_call_args(args);
            self.errors
                .push(errors::builtin_arity(name, 1, args.len(), span).with_hint("Write sum(values)."));
            return ResolvedType::Unknown;
        }
        let expression = Self::call_arg_expr(&args[0]);
        let expected = empty_list_literal(expression).then(|| list_ty(ResolvedType::Int));
        let actual = self.check_numeric_builtin_argument(&args[0], expected.as_ref());
        let source = referent(&actual);
        if matches!(source, ResolvedType::Unknown) {
            return ResolvedType::Unknown;
        }
        let Some(element) = sum_source_element(source) else {
            let hint = if matches!(source, ResolvedType::Tuple(_)) {
                "Write sum([first, second]) to add a fixed group of values."
            } else if matches!(source, ResolvedType::Bytes | ResolvedType::FrozenBytes) {
                "Add the byte values in a loop: `for byte in data: total += byte`."
            } else {
                "Pass a list, set, dict, frozen collection, range or generator of numbers."
            };
            self.errors.push(
                errors::type_mismatch(
                    "an iterable of numbers",
                    &self.diagnostic_type(&actual),
                    expression.span,
                )
                .with_hint(hint),
            );
            return ResolvedType::Unknown;
        };
        match element {
            ResolvedType::Bool => ResolvedType::Int,
            numeric if numeric_type_id_for_compat(numeric).is_some() => numeric.clone(),
            ResolvedType::Unknown => ResolvedType::Unknown,
            other => {
                let hint = if is_decimal_type(other) {
                    DECIMAL_ARITHMETIC_HINT
                } else {
                    "sum adds int, float, sized numeric or bool elements."
                };
                self.errors.push(
                    errors::type_mismatch("numeric elements", &self.diagnostic_type(other), expression.span)
                        .with_hint(hint),
                );
                ResolvedType::Unknown
            }
        }
    }

    /// Take the absolute value of any numeric type, returning that type.
    pub(super) fn check_builtin_absolute(&mut self, name: &str, args: &[CallArg], span: Span) -> ResolvedType {
        if args.len() != 1 {
            self.check_call_args(args);
            self.errors
                .push(errors::builtin_arity(name, 1, args.len(), span).with_hint("Write abs(value)."));
            return ResolvedType::Unknown;
        }
        let actual = self.check_numeric_builtin_argument(&args[0], None);
        let operand = referent(&actual);
        if numeric_type_id_for_compat(operand).is_some() || matches!(operand, ResolvedType::Unknown) {
            return operand.clone();
        }
        let hint = if is_decimal_type(operand) {
            DECIMAL_ARITHMETIC_HINT
        } else if *operand == ResolvedType::Bool {
            "A bool has no sign; write int(flag) for its 0 or 1."
        } else {
            "abs takes an int, float or sized numeric value."
        };
        self.errors.push(
            errors::type_mismatch(
                "numeric value",
                &self.diagnostic_type(&actual),
                Self::call_arg_expr(&args[0]).span,
            )
            .with_hint(hint),
        );
        ResolvedType::Unknown
    }

    /// Require integer bounds that hold every value as an `int`, checking each written bound once.
    pub(super) fn check_builtin_range(&mut self, name: &str, args: &[CallArg], span: Span) -> ResolvedType {
        if !(1..=3).contains(&args.len()) {
            self.errors.push(
                errors::type_mismatch("one to three int arguments", &format!("{} arguments", args.len()), span)
                    .with_hint(format!(
                        "Write {name}(stop), {name}(start, stop), or {name}(start, stop, step)."
                    )),
            );
        }
        for argument in args {
            let actual = self.check_numeric_builtin_argument(argument, Some(&ResolvedType::Int));
            let bound = referent(&actual);
            // `range(start..end)` takes one range value and lists its items.
            if args.len() == 1
                && matches!(bound, ResolvedType::Generic(name, _)
                    if name == RANGE_TYPE_NAME)
            {
                continue;
            }
            let hint = match numeric_type_id_for_compat(bound) {
                _ if matches!(bound, ResolvedType::Unknown) => continue,
                Some(id) if numeric_type_losslessly_widens_to(id, NumericTypeId::I64) => continue,
                Some(NumericTypeId::F32 | NumericTypeId::F64) => {
                    "range counts in integers; a float bound is not part of range.".to_owned()
                }
                Some(_) => format!(
                    "A `{}` bound may not fit in int; write value.try_resize[int]() and range over the Some value.",
                    self.diagnostic_type(bound)
                ),
                None if *bound == ResolvedType::Bool => "Write int(flag) for a bool's 0 or 1.".to_owned(),
                None => format!("Pass int bounds to {name}(...)."),
            };
            self.errors.push(
                errors::type_mismatch(
                    "int range bound",
                    &self.diagnostic_type(&actual),
                    Self::call_arg_expr(argument).span,
                )
                .with_hint(hint),
            );
        }
        list_ty(ResolvedType::Int)
    }

    /// Convert a number, a bool or numeric text with `int(...)` or `float(...)`; no argument gives zero.
    pub(super) fn check_builtin_numeric_conversion(
        &mut self,
        builtin: BuiltinFnId,
        name: &str,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        if args.len() > 1 {
            self.errors.push(
                errors::builtin_max_arity(name, 1, args.len(), span)
                    .with_hint(format!("Write {name}() or {name}(value).")),
            );
        }
        for argument in args {
            let actual = self.check_numeric_builtin_argument(argument, None);
            let scalar = referent(&actual);
            let admitted = numeric_type_id_for_compat(scalar).is_some()
                || matches!(
                    scalar,
                    ResolvedType::Bool | ResolvedType::Str | ResolvedType::FrozenStr | ResolvedType::Unknown
                );
            if !admitted {
                let hint = if is_decimal_type(scalar) {
                    format!("The language defines no {name}(...) of a decimal value.")
                } else {
                    format!("Pass a number, a bool or numeric text to {name}(...).")
                };
                self.errors.push(
                    errors::type_mismatch(
                        "number, bool or str",
                        &self.diagnostic_type(&actual),
                        Self::call_arg_expr(argument).span,
                    )
                    .with_hint(hint),
                );
            }
        }
        if builtin == BuiltinFnId::Int {
            ResolvedType::Int
        } else {
            ResolvedType::Float
        }
    }

    /// Check one already-bound argument exactly once within its ordinary call context.
    fn check_numeric_builtin_argument(&mut self, argument: &CallArg, expected: Option<&ResolvedType>) -> ResolvedType {
        let expression = Self::call_arg_expr(argument);
        self.check_call_argument_expression(expression, expected)
    }
}

/// The element `sum` adds from a source it can read in place: a collection's elements, a dictionary's keys, a range's
/// or a generator's items. A tuple, text and other values have none.
fn sum_source_element(source: &ResolvedType) -> Option<&ResolvedType> {
    match source {
        ResolvedType::FrozenList(element) | ResolvedType::FrozenSet(element) => Some(element),
        ResolvedType::FrozenDict(key, _) => Some(key),
        ResolvedType::Generic(name, arguments) => match collection_type_id(name) {
            Some(
                CollectionTypeId::List
                | CollectionTypeId::Set
                | CollectionTypeId::Dict
                | CollectionTypeId::FrozenList
                | CollectionTypeId::FrozenSet
                | CollectionTypeId::FrozenDict
                | CollectionTypeId::Generator,
            ) => arguments.first(),
            _ if name == RANGE_TYPE_NAME => arguments.first(),
            _ => source.iterator_item_type(),
        },
        _ => None,
    }
}

/// Numeric builtins read a borrowed value; the source reference does not change the required scalar or collection.
fn referent(mut ty: &ResolvedType) -> &ResolvedType {
    while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
        ty = inner;
    }
    ty
}

/// A data-free sum operand takes the builtin's int-list context; parentheses preserve that destination.
fn empty_list_literal(expression: &Spanned<Expr>) -> bool {
    match &expression.node {
        Expr::List(entries) => entries.is_empty(),
        Expr::Paren(inner) => empty_list_literal(inner),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::diagnostics::CompileError;
    use crate::typechecker::TypeChecker;

    /// Check `body` as the statements of one function, after the module declarations before a `---` line.
    fn check(body: &str) -> Result<Result<(), Vec<CompileError>>, Box<dyn std::error::Error>> {
        let (module, body) = body.split_once("\n---\n").unwrap_or(("", body));
        let source = format!("{module}\n\ndef observe() -> None:\n{body}\n");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        Ok(TypeChecker::new().check_test_program(&program))
    }

    /// `sum` and `abs` return each numeric family's own type, `range` takes lossless integer bounds, and the
    /// conversions take every number, bool and numeric text; each refused form names one that works.
    #[test]
    fn numeric_builtins_type_every_numeric_family() -> Result<(), Box<dyn std::error::Error>> {
        for body in [
            "    values: list[int] = [1]\n    total: int = sum(values)",
            "    values: list[u8] = [1u8]\n    total: u8 = sum(values)",
            "    values: list[i128] = [1i128]\n    total: i128 = sum(values)",
            "    values: list[float] = [1.5]\n    total: float = sum(values)",
            "    values: list[f32] = [1.5f32]\n    total: f32 = sum(values)",
            "    values: list[bool] = [true]\n    total: int = sum(values)",
            "    values: set[i16] = {1i16}\n    total: i16 = sum(values)",
            "    values: dict[u32, str] = {1u32: \"a\"}\n    total: u32 = sum(values)",
            "const VALUES: FrozenList[u16] = [1u16]\n---\n    total: u16 = sum(VALUES)",
            "const KEYS: FrozenDict[i32, str] = {1i32: \"a\"}\n---\n    total: i32 = sum(KEYS)",
            "    total: int = sum(range(4))",
            "    span = 1..4\n    total: int = sum(span)",
            "    values: list[u8] = [1u8]\n    total: u8 = sum(values.iter())",
            "    total: int = sum((value * 2 for value in [1, 2]))",
            "    total: int = sum([])",
            "    magnitude: int = abs(-2)",
            "    magnitude: i8 = abs(-3i8)",
            "    magnitude: u64 = abs(3u64)",
            "    magnitude: float = abs(-1.5)",
            "    magnitude: f32 = abs(-1.5f32)",
            "    stop: u8 = 3u8\n    steps = range(stop)",
            "    start: i32 = 1i32\n    steps = range(start, 9, 2)",
            "    steps: list[int] = range(1..4)",
            "    whole: int = int(2.5)\n    sized: int = int(2u8)\n    text: int = int(\"2\")\n    flag: int = int(true)",
            "    real: float = float(2)\n    sized: float = float(2u8)\n    text: float = float(\"2.5\")",
            "    flag: float = float(true)\n    zero: float = float()\n    none: int = int()",
        ] {
            check(body)?.map_err(|errors| format!("{body}: {errors:?}"))?;
        }
        for body in [
            "    values: list[int] = [1]\n    total: u8 = sum(values)",
            "    values: list[u8] = [1u8]\n    total: i8 = sum(values)",
            "    magnitude: i8 = abs(-2)",
        ] {
            check(body)?
                .err()
                .ok_or_else(|| format!("a result keeps its numeric type: {body}"))?;
        }
        let decimal = super::DECIMAL_ARITHMETIC_HINT;
        for (body, hint) in [
            (
                "    total = sum([\"x\"])",
                "sum adds int, float, sized numeric or bool elements.",
            ),
            (
                "    total = sum((1, 2))",
                "Write sum([first, second]) to add a fixed group of values.",
            ),
            ("    total = sum(b\"ab\")", "Add the byte values in a loop"),
            (
                "    total = sum(1)",
                "Pass a list, set, dict, frozen collection, range or generator of numbers.",
            ),
            (
                "    price: decimal[10, 2] = 1.00d\n    prices: list[decimal[10, 2]] = [price]\n    total = sum(prices)",
                decimal,
            ),
            (
                "    magnitude = abs(true)",
                "A bool has no sign; write int(flag) for its 0 or 1.",
            ),
            (
                "    magnitude = abs(\"x\")",
                "abs takes an int, float or sized numeric value.",
            ),
            ("    price: decimal[10, 2] = 1.00d\n    magnitude = abs(price)", decimal),
            ("    steps = range(1.5)", "a float bound is not part of range."),
            (
                "    stop: u64 = 3u64\n    steps = range(stop)",
                "A `u64` bound may not fit in int;",
            ),
            ("    steps = range(true)", "Write int(flag) for a bool's 0 or 1."),
            ("    steps = range(\"3\")", "Pass int bounds to range(...)."),
            (
                "    whole = int([1])",
                "Pass a number, a bool or numeric text to int(...).",
            ),
            (
                "    real = float([1])",
                "Pass a number, a bool or numeric text to float(...).",
            ),
        ] {
            let errors = check(body)?.err().ok_or_else(|| format!("accepted: {body}"))?;
            assert!(
                errors
                    .iter()
                    .any(|error| error.hints().iter().any(|given| given.contains(hint))),
                "{body}: expected the hint {hint:?}: {errors:?}"
            );
        }
        Ok(())
    }
}
