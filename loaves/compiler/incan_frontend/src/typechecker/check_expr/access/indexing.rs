//! Tuple, type, JSON and collection indexing and slicing.

use super::rust_deref::RustIndexing;
use super::{
    CallArg, CollectionTypeId, ConstructorId, Expr, IdentKind, IntLiteral, Literal, ResolvedOperatorKind, ResolvedType,
    SLICE_HOOK, SliceExpr, Span, Spanned, Type, TypeChecker, TypeInfo, UnaryOp, collection_name, collection_type_id,
    constructors, errors, is_frozen_bytes, is_frozen_str, is_intlike_for_index, is_str_like, numerics, option_ty,
    resolve_type, stdlib,
};
use crate::typechecker::receiver_change::ReceiverUse;

impl TypeChecker {
    /// Return the constant a tuple index spells: an integer literal, a negated one, which counts from the end, or
    /// either in parentheses.
    ///
    /// Body IR shares this classification so checked negative and parenthesized tuple indices survive as constants,
    /// without folding ordinary arithmetic or collection indices at the replacement boundary.
    pub(crate) fn constant_tuple_index(index: &Spanned<Expr>) -> Option<i64> {
        match &index.node {
            Expr::Literal(Literal::Int(literal)) => Some(literal.value),
            Expr::Unary(UnaryOp::Neg, operand) => match &operand.node {
                Expr::Literal(Literal::Int(literal)) => literal.value.checked_neg(),
                _ => None,
            },
            Expr::Paren(inner) => Self::constant_tuple_index(inner),
            _ => None,
        }
    }

    /// Find the element a tuple index names. A negative index counts back from the end, so `-1` names the last one.
    pub(crate) fn tuple_position(raw_idx: i64, len: usize) -> Option<usize> {
        if raw_idx < 0 {
            let back = usize::try_from(raw_idx.unsigned_abs()).ok()?;
            len.checked_sub(back)
        } else {
            usize::try_from(raw_idx).ok().filter(|&position| position < len)
        }
    }

    /// Normalize a tuple index (supports negative indices) and emit bounds errors.
    pub(super) fn resolve_tuple_index(&mut self, raw_idx: i64, len: usize, span: Span) -> Option<usize> {
        let position = Self::tuple_position(raw_idx, len);
        if position.is_none() {
            self.errors.push(errors::tuple_index_out_of_bounds(raw_idx, len, span));
        }
        position
    }

    /// Recognize `TypeName[T]` receiver expressions used for type-owned calls.
    ///
    /// The subscript supplies type arguments; it does not change which type owns the call. Resolving to `Unknown`
    /// here left `FactoryBox[int].make(...)` with no receiver type, so method resolution never matched a declaration
    /// and recorded no identity for the call. Lowering then had nothing to project with and emitted the source
    /// spelling, while the declaration was emitted under its projection. Keeping the nominal type gives the
    /// subscripted spelling the same receiver the bare `FactoryBox.make(...)` form already has.
    pub(super) fn resolve_type_index_expression(
        &self,
        base_ty: &ResolvedType,
        base: &Spanned<Expr>,
        index: &Spanned<Expr>,
    ) -> Option<ResolvedType> {
        let ResolvedType::Named(name) = base_ty else {
            return None;
        };
        if !matches!(self.type_info.ident_kind(base.span), Some(IdentKind::TypeName)) {
            return None;
        }
        // `Deque[str]` applies a type argument; dropping it here left the receiver generic over nothing, so a
        // classmethod returning `Self` produced `Deque[Unknown]` and every later substitution carried the
        // unknown forward. See #1494, where it surfaced as a string literal reaching a `String` parameter
        // unconverted -- the literal was correct for the element type it had been given.
        match self.type_arguments_from_index_expression(index) {
            Some(args) if !args.is_empty() => Some(ResolvedType::Generic(name.clone(), args)),
            _ => Some(base_ty.clone()),
        }
    }

    /// Read one type application's arguments out of the expression the parser produced for its brackets.
    ///
    /// A type application and a subscript are the same syntax, so the arguments arrive as an expression rather
    /// than as types: `Deque[str]` is an index whose index is an identifier, and `Dict[str, int]` one whose index
    /// is a tuple. Only identifiers and nested applications are read; anything else is a genuine subscript and
    /// returns `None` so the caller keeps its existing behavior rather than inventing a type from a value.
    pub(super) fn type_arguments_from_index_expression(&self, index: &Spanned<Expr>) -> Option<Vec<ResolvedType>> {
        let elements: Vec<&Spanned<Expr>> = match &index.node {
            Expr::Tuple(items) => items.iter().collect(),
            _ => vec![index],
        };
        let mut args = Vec::new();
        for element in elements {
            args.push(self.type_argument_from_expression(element)?);
        }
        Some(args)
    }

    /// Resolve one type argument spelled as an expression, including a nested application such as `list[str]`.
    pub(super) fn type_argument_from_expression(&self, expr: &Spanned<Expr>) -> Option<ResolvedType> {
        match &expr.node {
            Expr::Ident(name) => Some(resolve_type(&Type::Simple(name.clone()), &self.symbols)),
            Expr::Paren(inner) => self.type_argument_from_expression(inner),
            Expr::Index(base, index) => {
                let Expr::Ident(name) = &base.node else {
                    return None;
                };
                let args = self.type_arguments_from_index_expression(index)?;
                Some(ResolvedType::Generic(name.clone(), args))
            }
            _ => None,
        }
    }

    /// Return whether `ty` is the compiler-owned `std.json.JsonValue` wrapper over the raw runtime carrier.
    pub(super) fn is_std_json_value_type(&self, ty: &ResolvedType) -> bool {
        let type_name = match ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            _ => return false,
        };
        if !stdlib::is_json_value_type_name(type_name) {
            return false;
        }
        matches!(
            self.lookup_semantic_type_info(type_name),
            Some(TypeInfo::Newtype(info))
                if matches!(
                    &info.underlying,
                    ResolvedType::RustPath(path) if path == stdlib::JSON_VALUE_RUST_PATH
                ) || matches!(&info.underlying, ResolvedType::Named(name) if name == "RustJsonValue")
        )
    }

    /// Return whether an index type can select one of `JsonValue`'s source-authored `__getitem__` overloads.
    pub(super) fn is_std_json_value_index_type(index_ty: &ResolvedType) -> bool {
        matches!(index_ty, ResolvedType::Int | ResolvedType::Str | ResolvedType::Unknown) || is_frozen_str(index_ty)
    }

    /// Type-check an indexing expression (`base[index]`) and retain its exact element type. Explicit references
    /// retain the collection's element type, and owned and frozen byte sequences expose `u8` elements matching their
    /// checked byte storage; source indices remain signed. Mutability and ownership remain governed by the original
    /// indexed place.
    pub(in crate::typechecker::check_expr) fn check_index(
        &mut self,
        base: &Spanned<Expr>,
        index: &Spanned<Expr>,
        span: Span,
    ) -> ResolvedType {
        let mut base_ty = self.check_type_receiver_expr(base);
        if let Some(ty) = self.resolve_type_index_expression(&base_ty, base, index) {
            return ty;
        }
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = base_ty {
            base_ty = *inner;
        }
        if let Some(settled) = self.settled_empty_collection_receiver(base) {
            base_ty = settled;
        }
        let index_ty = self.check_expr(index);
        if let Some(never) = Self::never_after_operands([&base_ty, &index_ty]) {
            return never;
        }
        // A native fixed-size array reads its checked element type at any integer index.
        if let ResolvedType::RustPath(path) = &base_ty
            && let Some((element, _length)) = self.rust_array_parts(path)
        {
            self.require_int_index(&index_ty, index);
            return element;
        }
        if self.is_std_json_value_type(&base_ty) && !Self::is_std_json_value_index_type(&index_ty) {
            self.errors.push(errors::json_value_index_type_mismatch(
                &self.diagnostic_type(&index_ty),
                index.span,
            ));
            return option_ty(ResolvedType::Named(stdlib::JSON_VALUE_TYPE_NAME.to_string()));
        }
        // A native container that no source type names is indexed through its own `Index` impl (#2977): typed by the
        // impl's `Output`, refused where Rust declares none for this index (#3905), and refused, naming what the facts
        // lack, where they give no `Output` (#3918).
        if self.is_native_index_receiver(&base_ty) {
            if let Some(output) = self.retain_rust_index(base, &base_ty, &index_ty, span) {
                return output;
            }
            return match self.rust_indexing_without_output(base, &base_ty, Some(&index_ty)) {
                RustIndexing::Undeclared => {
                    self.errors.push(rust_value_not_indexable(
                        &self.diagnostic_source_type(&base_ty),
                        &self.diagnostic_source_type(&index_ty),
                        span,
                    ));
                    ResolvedType::Unknown
                }
                RustIndexing::Unanswered => {
                    self.errors.push(rust_index_without_output(
                        &self.diagnostic_source_type(&base_ty),
                        &self.diagnostic_source_type(&index_ty),
                        span,
                    ));
                    ResolvedType::Unknown
                }
            };
        }

        self.checked_index_result(base, base_ty, index, index_ty, span)
    }

    /// Check the selected language index hook against the receiver's settled key and element types.
    fn checked_index_result(
        &mut self,
        base: &Spanned<Expr>,
        base_ty: ResolvedType,
        index: &Spanned<Expr>,
        index_ty: ResolvedType,
        span: Span,
    ) -> ResolvedType {
        match base_ty {
            ResolvedType::Generic(name, args) => match collection_type_id(name.as_str()) {
                Some(CollectionTypeId::List) if !args.is_empty() => {
                    self.require_int_index(&index_ty, index);
                    args[0].clone()
                }
                Some(CollectionTypeId::Dict) if args.len() >= 2 => {
                    let key_ty = &args[0];
                    if self.types_compatible(&index_ty, key_ty) {
                        // A numeric key of a narrower type is widened to the key type where it is lowered (RFC 009).
                        self.record_read_destination_if_compatible(index.span, &index_ty, key_ty);
                    } else {
                        self.errors.push(errors::index_type_mismatch(
                            &self.diagnostic_type(key_ty),
                            &self.diagnostic_type(&index_ty),
                            index.span,
                        ));
                    }
                    args[1].clone()
                }
                Some(CollectionTypeId::Tuple) => self.check_tuple_element_index(&args, index, span),
                _ => {
                    let receiver_ty = ResolvedType::Generic(name, args);
                    if let Some(ret) = self.resolve_index_dunder(base, &receiver_ty, index, &index_ty, span) {
                        ret
                    } else {
                        self.errors.push(errors::missing_method(
                            &self.diagnostic_type(&receiver_ty),
                            "__getitem__",
                            span,
                        ));
                        ResolvedType::Unknown
                    }
                }
            },
            ty if matches!(ty, ResolvedType::Str | ResolvedType::Bytes)
                || is_frozen_str(&ty)
                || is_frozen_bytes(&ty) =>
            {
                self.require_int_index(&index_ty, index);
                if matches!(ty, ResolvedType::Bytes) || is_frozen_bytes(&ty) {
                    ResolvedType::Numeric(numerics::NumericTypeId::U8)
                } else {
                    ResolvedType::Str
                }
            }
            // A `const` `FrozenList[T]` is read like a list: `items[i]` is the element at an `int` index, counted from
            // the end when negative, or an `IndexError` at run time (#1757).
            ResolvedType::FrozenList(elem_ty) => {
                self.require_int_index(&index_ty, index);
                *elem_ty
            }
            // A `const` `FrozenDict[K, V]` is read like a dict: `table[key]` is the value, or a `KeyError` at run
            // time. A text key (`str` or `FrozenStr`) accepts any text probe (#1757).
            ResolvedType::FrozenDict(key_ty, value_ty) => {
                let text_probe_for_text_key = is_str_like(&index_ty) && is_str_like(&key_ty);
                if !text_probe_for_text_key && self.types_compatible(&index_ty, &key_ty) {
                    self.record_read_destination_if_compatible(index.span, &index_ty, &key_ty);
                } else if !text_probe_for_text_key {
                    self.errors.push(errors::index_type_mismatch(
                        &self.diagnostic_type(&key_ty),
                        &self.diagnostic_type(&index_ty),
                        index.span,
                    ));
                }
                *value_ty
            }
            ResolvedType::Tuple(elements) => self.check_tuple_element_index(&elements, index, span),
            ty if self.is_user_operator_receiver(&ty) => {
                if let Some(ret) = self.resolve_index_dunder(base, &ty, index, &index_ty, span) {
                    ret
                } else {
                    self.errors
                        .push(errors::missing_method(&self.diagnostic_type(&ty), "__getitem__", span));
                    ResolvedType::Unknown
                }
            }
            // The indexed value's own check left it untyped; that check owns the diagnostic.
            ResolvedType::Unknown => ResolvedType::Unknown,
            // A scalar, `None`, a function value or any other value without element access (#3885).
            ty => {
                self.errors
                    .push(errors::not_indexable(&self.diagnostic_source_type(&ty), span));
                ResolvedType::Unknown
            }
        }
    }

    /// Report an index whose checked type is not an integer where the receiver is indexed by position.
    ///
    /// RFC 164: a `Borrowed[int]` index is read as the `int` it lends, by the rule every borrowed value is read by.
    pub(super) fn require_int_index(&mut self, index_ty: &ResolvedType, index: &Spanned<Expr>) {
        if let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = index_ty
            && self.borrowed_source_value_materializes(index_ty)
            && is_intlike_for_index(inner)
        {
            self.record_read_destination_if_compatible(index.span, index_ty, &ResolvedType::Int);
            return;
        }
        if !is_intlike_for_index(index_ty) {
            self.errors.push(errors::index_type_mismatch(
                "int",
                &self.diagnostic_type(index_ty),
                index.span,
            ));
        }
    }

    /// Whether an indexed receiver can only be a native container: a Rust path, or a named or applied type that is no
    /// builtin collection and no source declaration (#2977). Source collections and types keep their own indexing.
    fn is_native_index_receiver(&self, ty: &ResolvedType) -> bool {
        if self.is_std_json_value_type(ty) || self.is_user_operator_receiver(ty) {
            return false;
        }
        match ty {
            ResolvedType::RustPath(_) => true,
            ResolvedType::Generic(name, _) => {
                collection_type_id(name.as_str()).is_none() && self.lookup_semantic_type_info(name).is_none()
            }
            ResolvedType::Named(name) => self.lookup_semantic_type_info(name).is_none(),
            _ => false,
        }
    }

    /// Require a constant integer tuple index and bounds-check it before selecting the element type.
    ///
    /// Generic tuple syntax and resolved tuple carriers share this diagnostic and indexing contract.
    pub(super) fn check_tuple_element_index(
        &mut self,
        elements: &[ResolvedType],
        index: &Spanned<Expr>,
        span: Span,
    ) -> ResolvedType {
        let Some(raw) = Self::constant_tuple_index(index) else {
            self.errors.push(errors::tuple_index_requires_int_literal(index.span));
            return ResolvedType::Unknown;
        };
        if let Some(index) = self.resolve_tuple_index(raw, elements.len(), span) {
            return elements.get(index).cloned().unwrap_or(ResolvedType::Unknown);
        }
        ResolvedType::Unknown
    }

    /// Type-check a slicing expression (`base[start:end:step]`) and return the sliced type. Text and byte slices
    /// produce owned values, including when the receiver is frozen. Native byte views use their inspected Deref
    /// targets and retain an ordinary borrowed slice call; every bound is checked exactly once.
    pub(in crate::typechecker::check_expr) fn check_slice(
        &mut self,
        base: &Spanned<Expr>,
        slice: &SliceExpr,
        span: Span,
    ) -> ResolvedType {
        let base_ty = self.check_expr(base);
        let base_ty = self.settled_empty_collection_receiver(base).unwrap_or(base_ty);

        let start_ty = slice.start.as_ref().map(|s| self.check_expr(s));
        let end_ty = slice.end.as_ref().map(|e| self.check_expr(e));
        let step_ty = slice.step.as_ref().map(|st| self.check_expr(st));
        let bounds = [&start_ty, &end_ty, &step_ty].into_iter().flatten();
        if let Some(never) = Self::never_after_operands(std::iter::once(&base_ty).chain(bounds)) {
            return never;
        }

        if self.retain_rust_byte_slice(base, &base_ty, span).is_some() {
            self.require_int_slice_component(start_ty.as_ref(), slice.start.as_deref());
            self.require_int_slice_component(end_ty.as_ref(), slice.end.as_deref());
            self.require_int_slice_component(step_ty.as_ref(), slice.step.as_deref());
            return ResolvedType::Bytes;
        }
        // A Rust value is sliced through its range `Index` impl, whose `Output` is a borrowed view and not a value of
        // its own: refused where it declares none (#3905), and refused as a slice otherwise (#3918).
        if self.is_native_index_receiver(&base_ty) {
            return match self.rust_indexing_without_output(base, &base_ty, None) {
                RustIndexing::Undeclared => self.refuse_unsliceable(base_ty, span),
                RustIndexing::Unanswered => {
                    self.errors
                        .push(rust_value_not_sliceable(&self.diagnostic_source_type(&base_ty), span));
                    ResolvedType::Unknown
                }
            };
        }

        let bytes = self.is_builtin_bytes_slice_base(&base_ty);
        match base_ty {
            ty if self.is_user_operator_receiver(&ty) => {
                let errors_before = self.errors.len();
                self.require_int_slice_component(start_ty.as_ref(), slice.start.as_deref());
                self.require_int_slice_component(end_ty.as_ref(), slice.end.as_deref());
                self.require_int_slice_component(step_ty.as_ref(), slice.step.as_deref());
                if self.errors.len() > errors_before {
                    return ResolvedType::Unknown;
                }
                self.resolve_slice_dunder(base, &ty, slice, span).unwrap_or_else(|| {
                    self.errors
                        .push(errors::missing_method(&self.diagnostic_type(&ty), SLICE_HOOK, span));
                    ResolvedType::Unknown
                })
            }
            ty if self.is_builtin_text_slice_base(&ty) || bytes => {
                // Reuse the already checked components so their diagnostics retain their original spans.
                self.require_int_slice_component(start_ty.as_ref(), slice.start.as_deref());
                self.require_int_slice_component(end_ty.as_ref(), slice.end.as_deref());
                self.require_int_slice_component(step_ty.as_ref(), slice.step.as_deref());
                if bytes { ResolvedType::Bytes } else { ResolvedType::Str }
            }
            ResolvedType::Generic(name, args) => match collection_type_id(name.as_str()) {
                Some(CollectionTypeId::List) => {
                    // Validate slice bounds/step for lists as well (indices must be int-like).
                    self.require_int_slice_component(start_ty.as_ref(), slice.start.as_deref());
                    self.require_int_slice_component(end_ty.as_ref(), slice.end.as_deref());
                    self.require_int_slice_component(step_ty.as_ref(), slice.step.as_deref());
                    ResolvedType::Generic(collection_name(CollectionTypeId::List).to_string(), args)
                }
                _ => self.refuse_unsliceable(ResolvedType::Generic(name, args), span),
            },
            // The sliced value's own check left it untyped; that check owns the diagnostic.
            ResolvedType::Unknown => ResolvedType::Unknown,
            ty => self.refuse_unsliceable(ty, span),
        }
    }

    /// Recognize the checker type of a builtin text slice receiver. An explicit ownership mode changes access to
    /// text storage, while slicing reads that storage and produces a new runtime string.
    pub(in crate::typechecker) fn is_builtin_text_slice_base(&self, ty: &ResolvedType) -> bool {
        if let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            return matches!(inner.as_ref(), ResolvedType::Str);
        }
        let value = self.explicit_ownership_value_type_ref(ty).unwrap_or(ty);
        matches!(value, ResolvedType::Str) || is_frozen_str(value)
    }

    /// Recognize builtin bytes storage from its checked type. A borrowed or frozen base is read into a fresh slice.
    pub(in crate::typechecker) fn is_builtin_bytes_slice_base(&self, ty: &ResolvedType) -> bool {
        let value = match ty {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => inner.as_ref(),
            ty => self.explicit_ownership_value_type_ref(ty).unwrap_or(ty),
        };
        matches!(value, ResolvedType::Bytes) || is_frozen_bytes(value)
    }

    /// Refuse slice syntax on a value whose type defines no slicing (#3885): a dict, a set, a tuple, an `Option`, a
    /// scalar, `None` or a function value. The refusal is the one a model without `__getslice__` already receives,
    /// so a passing check never leaves a slice untyped.
    fn refuse_unsliceable(&mut self, ty: ResolvedType, span: Span) -> ResolvedType {
        self.errors.push(errors::unsliceable_type(
            &self.diagnostic_source_type(&ty),
            SLICE_HOOK,
            span,
        ));
        ResolvedType::Unknown
    }

    /// Validate a present slice component using its already checked type and original source span.
    fn require_int_slice_component(&mut self, ty: Option<&ResolvedType>, expr: Option<&Spanned<Expr>>) {
        if let (Some(ty), Some(expr)) = (ty, expr) {
            self.require_int_index(ty, expr);
        }
    }

    /// Resolve `base[start:end:step]` on a user type through its `__getslice__` hook (`Sliceable[T]`), recording the
    /// operator call for lowering. A hook declared `mut self` changes `base`, and is checked as a method call's
    /// receiver is.
    ///
    /// The hook takes each part as an `Option[int]`: `Some` of the written part, `None` for an omitted one. The parts
    /// are checked once as `int` by the caller; the hook is resolved against placeholder `Option[int]` arguments at
    /// a zero-width span after the slice, so no fact of a written part is checked or recorded twice. Returns `None`
    /// when the type defines no `__getslice__`.
    pub(super) fn resolve_slice_dunder(
        &mut self,
        base: &Spanned<Expr>,
        base_ty: &ResolvedType,
        slice: &SliceExpr,
        span: Span,
    ) -> Option<ResolvedType> {
        // Two generated slices at one source range differ only in their expansion, so the key keeps it.
        let placeholder_span = Span::new(span.end, span.end).with_expansion(span.expansion);
        let placeholder = |present: bool| {
            let value = if present {
                Expr::Call(
                    Box::new(Spanned::new(
                        Expr::Ident(constructors::as_str(ConstructorId::Some).to_string()),
                        placeholder_span,
                    )),
                    Vec::new(),
                    vec![CallArg::Positional(Spanned::new(
                        Expr::Literal(Literal::Int(IntLiteral::synthetic(0))),
                        placeholder_span,
                    ))],
                )
            } else {
                Expr::Literal(Literal::None)
            };
            CallArg::Positional(Spanned::new(value, placeholder_span))
        };
        let args = [slice.start.is_some(), slice.end.is_some(), slice.step.is_some()]
            .into_iter()
            .map(placeholder)
            .collect::<Vec<_>>();
        let arg_types = vec![option_ty(ResolvedType::Int); args.len()];
        let ret = self.resolve_receiver_operator_dunder(
            base,
            base_ty,
            SLICE_HOOK,
            ReceiverUse::Slice,
            &args,
            &arg_types,
            span,
            None,
        )?;
        self.type_info
            .record_resolved_operator_call(span, SLICE_HOOK, ResolvedOperatorKind::Slice);
        Some(ret)
    }
}

/// Refuse indexing a Rust value whose type declares no `Index` implementation that takes the index's type (#3905).
fn rust_value_not_indexable(type_name: &str, index_type: &str, span: Span) -> crate::diagnostics::CompileError {
    crate::diagnostics::CompileError::type_error(format!("Type '{type_name}' is not indexable by '{index_type}'"), span)
        .with_hint("A Rust type is indexed only where Rust declares an `Index` implementation for the index's type")
}

/// A Rust value whose facts select no `Index` output for the program's index: the check cannot type the element, so it
/// refuses the expression and names the facts it lacks (#3918).
fn rust_index_without_output(type_name: &str, index_type: &str, span: Span) -> crate::diagnostics::CompileError {
    crate::diagnostics::CompileError::type_error(
        format!("The Rust facts of '{type_name}' give no element type for an index of type '{index_type}'"),
        span,
    )
    .with_hint(
        "Index it by a type its `Index` implementation takes, such as an `int` position, or read it through its \
         methods",
    )
}

/// Rust slices a value by indexing it with a range, which gives a borrowed view rather than a value of its own, so
/// Incan's slice syntax does not reach it (#3918).
fn rust_value_not_sliceable(type_name: &str, span: Span) -> crate::diagnostics::CompileError {
    crate::diagnostics::CompileError::type_error(format!("A Rust value of type '{type_name}' cannot be sliced"), span)
        .with_hint(
            "Rust slices it with a range index, which gives a borrowed view, not a value; read its elements through \
             its methods, such as `.iter()`",
        )
}

#[cfg(test)]
#[path = "indexing_tests.rs"]
mod tests;
