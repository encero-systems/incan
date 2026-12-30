//! Builtin, surface-function, and stdlib-module call dispatch.

use super::TypeChecker;
use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::derive_requirements::DeriveSupport;
use crate::typechecker::helpers::{collection_type_id, dict_ty, is_frozen_str, list_ty, option_ty, result_ty, set_ty};
use incan_lang::lang::builtins::{self as core_builtins, BuiltinFnId};
use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::stdlib;
use incan_lang::lang::surface::constructors::{self as surface_constructors, ConstructorId};
use incan_lang::lang::surface::types::{self as surface_types, SurfaceTypeId};
use incan_lang::lang::traits::{self as core_traits, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

impl TypeChecker {
    /// Return the builtin member name for an explicit `std.builtins.<name>` callee.
    pub(in crate::typechecker::check_expr) fn explicit_builtin_member_name(callee: &Spanned<Expr>) -> Option<&str> {
        let Expr::Field(namespace, member) = &callee.node else {
            return None;
        };
        if Self::is_explicit_builtin_namespace_expr(namespace) {
            Some(member.as_str())
        } else {
            None
        }
    }

    /// Type-check the arguments of a `print`/`println` call and refuse any that has no printed form (#1748).
    ///
    /// Every argument is checked as usual so its own diagnostics still surface. An argument displays under the rule
    /// `str(...)` and an f-string `{value}` share (see [`Self::check_display_operand`]): a tuple, list, dict, set,
    /// `Option` or `Result` prints its structure, an `Error` adopter with no `__str__` is recorded to print its
    /// `message()` (#1778), and only a value with no printed form is refused, with the call's own spelling (`builtin`)
    /// in the message.
    fn check_print_call_args(&mut self, builtin: &str, args: &[CallArg]) {
        for arg in args {
            let arg_expr = Self::call_arg_expr(arg);
            self.call_argument_depth += 1;
            let arg_ty = self.check_expr(arg_expr);
            self.call_argument_depth -= 1;
            self.check_display_operand(errors::DisplayPosition::Print { builtin }, arg_expr, &arg_ty);
        }
    }

    /// Return whether an expression is the explicit builtin namespace `std.builtins`.
    pub(in crate::typechecker::check_expr) fn is_explicit_builtin_namespace_expr(expr: &Spanned<Expr>) -> bool {
        let Expr::Field(root, namespace) = &expr.node else {
            return false;
        };
        namespace == stdlib::STDLIB_BUILTINS && matches!(&root.node, Expr::Ident(name) if name == stdlib::STDLIB_ROOT)
    }

    /// Typecheck an explicit builtin-function call without allowing root-scope shadowing to intercept it.
    pub(in crate::typechecker::check_expr) fn check_explicit_builtin_call(
        &mut self,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        if core_builtins::from_str(name).is_none() {
            self.check_call_args(args);
            self.errors
                .push(errors::missing_method("std.builtins", name, call_span));
            return ResolvedType::Unknown;
        }

        self.check_builtin_call_inner(name, args, call_span, expected_return_ty, false)
            .unwrap_or(ResolvedType::Unknown)
    }

    /// Return the union a `Some(payload)` checked against `Option[expected_inner]` injects its payload into.
    ///
    /// The destination's inner type, with source aliases expanded, must be an anonymous union that admits the
    /// payload as one of its members, while the payload's own type is neither that union (a value already carried in
    /// the wrapper needs no injection; a union-to-union widening keeps its own path) nor a placeholder the checker
    /// has not resolved (`Unknown`, `Never`, a type variable, an inferred call-site slot), so error recovery and
    /// generic bodies never record an instantiation the program did not establish.
    fn some_payload_union_wrapper(
        &self,
        payload_ty: &ResolvedType,
        expected_inner: &ResolvedType,
    ) -> Option<ResolvedType> {
        let expected_inner = self.expand_type_aliases(expected_inner.clone());
        if !expected_inner.is_union() || payload_ty.is_union() {
            return None;
        }
        if matches!(
            payload_ty,
            ResolvedType::Unknown | ResolvedType::Never | ResolvedType::TypeVar(_) | ResolvedType::CallSiteInfer
        ) || self.is_generic_placeholder_type(payload_ty)
        {
            return None;
        }
        self.types_compatible(payload_ty, &expected_inner)
            .then_some(expected_inner)
    }

    /// Return the string type a `Some(payload)` checked against `Option[expected_inner]` converts a `FrozenStr` payload
    /// to.
    ///
    /// `FrozenStr` (which is also what a `const` declared `str` carries) reads anywhere `str` is expected, but the two
    /// are stored differently, so a `FrozenStr` payload placed in an `Option[str]` or an `Option[FrozenStr]` is
    /// converted to the destination's own string type at the constructor's argument. The destination's inner type,
    /// with source aliases expanded, must be `str` or `FrozenStr`; any other payload records nothing.
    fn some_payload_string_destination(
        &self,
        payload_ty: &ResolvedType,
        expected_inner: &ResolvedType,
    ) -> Option<ResolvedType> {
        if !is_frozen_str(payload_ty) {
            return None;
        }
        let expected_inner = self.expand_type_aliases(expected_inner.clone());
        (matches!(expected_inner, ResolvedType::Str) || is_frozen_str(&expected_inner)).then_some(expected_inner)
    }

    // ---- Rust boundary matching and coercion recording ----

    /// Type-check an ordinary builtin call, optionally retaining an already-known result context.
    pub(in crate::typechecker::check_expr::calls) fn check_builtin_call(
        &mut self,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        self.check_builtin_call_inner(name, args, call_span, expected_return_ty, true)
    }

    /// Return exact type arguments from a context that matches a collection constructor.
    ///
    /// This is deliberately stricter than ordinary compatibility: an empty constructor can adopt a
    /// destination's arguments only when the canonical collection identity and arity already agree. Other calls retain
    /// their existing argument-derived inference so a contextual type never reclassifies the constructor. A borrowed
    /// destination is matched by its referent, as for a collection literal: the call builds the referent and the use
    /// site takes the borrow.
    fn matching_collection_constructor_args(
        expected_return_ty: Option<&ResolvedType>,
        collection: CollectionTypeId,
        arity: usize,
    ) -> Option<&[ResolvedType]> {
        let referent = match expected_return_ty {
            Some(ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let Some(ResolvedType::Generic(name, type_args)) = referent else {
            return None;
        };
        (collection_type_id(name) == Some(collection) && type_args.len() == arity).then_some(type_args)
    }

    /// Return the element type `list(source)` collects, or `None` when the source is not iterable.
    ///
    /// The rule is the built-in loop-header rule (`infer_iterator_element_type`): a collection yields its items, a
    /// dict its keys, text its one-character strings, bytes its integers, and an `Iterator[T]` or `Generator[T]` its
    /// `T`. A Rust value the checker cannot see into (a `rust::` import or an unresolved type) is accepted with an
    /// unknown element, as a loop over it is. Everything else is refused so the call never lowers to an undefined
    /// conversion: a scalar, a tuple, an `Option`, and also a class or model that implements `__iter__` / `__next__`,
    /// which a `for` statement accepts through `resolve_iteration_protocol` but which no `list(...)` lowering drives
    /// yet.
    fn list_constructor_item_type(&self, source_ty: &ResolvedType) -> Option<ResolvedType> {
        match source_ty {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.list_constructor_item_type(inner),
            ResolvedType::RustPath(_) | ResolvedType::Unknown => Some(ResolvedType::Unknown),
            ResolvedType::Tuple(_) => None,
            _ => {
                let elem_ty = self.infer_iterator_element_type(source_ty);
                (!matches!(elem_ty, ResolvedType::Unknown)).then_some(elem_ty)
            }
        }
    }

    /// Typecheck a builtin call, optionally preserving ordinary root-name shadowing behavior.
    fn check_builtin_call_inner(
        &mut self,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
        respect_shadowing: bool,
    ) -> Option<ResolvedType> {
        let has_call_root_binding = respect_shadowing && self.has_non_builtin_call_root_binding(name);
        let surface_type_binding = respect_shadowing
            .then(|| self.active_surface_type_import(name))
            .flatten();

        if let Some(cid) = surface_constructors::from_str(name) {
            if has_call_root_binding {
                return None;
            }
            return Some(self.check_builtin_variant_call(cid, args, call_span, expected_return_ty));
        }
        if let Some(bid) = core_builtins::from_str(name) {
            if has_call_root_binding {
                return None;
            }
            self.type_info.record_resolved_builtin_call(call_span, bid);
            return Some(self.check_builtin_core_call(bid, name, args, call_span, expected_return_ty));
        }

        let surface_type = surface_type_binding.or_else(|| {
            if has_call_root_binding {
                None
            } else {
                surface_types::from_str(name)
            }
        });
        if let Some(tid) = surface_type {
            if has_call_root_binding {
                debug_assert_eq!(surface_type_binding, Some(tid));
            }
            return self.check_builtin_surface_constructor(tid, args, call_span);
        }

        let cid = collection_type_id(name)?;
        if has_call_root_binding {
            return None;
        }
        self.check_builtin_collection_constructor(cid, name, args, call_span, expected_return_ty)
    }

    /// Check a selected Result or Option constructor without changing contextual payload inference.
    fn check_builtin_variant_call(
        &mut self,
        cid: ConstructorId,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        match cid {
            ConstructorId::Ok | ConstructorId::Err => {
                let branch_value = self.branch_value_without_destination == Some(call_span);
                self.check_builtin_result_variant(cid, args, expected_return_ty, branch_value)
            }
            ConstructorId::Some => self.check_builtin_some_variant(args, call_span, expected_return_ty),
            ConstructorId::None => option_ty(ResolvedType::Unknown),
        }
    }

    /// Check an Ok or Err payload before settling its open side from the destination or enclosing function. A declared
    /// unit payload settles an absent literal at its source span too, so Body IR never sees the constructor's unit
    /// result beside an undetermined Option payload. A diverging payload prevents constructing any Result value.
    fn check_builtin_result_variant(
        &mut self,
        cid: ConstructorId,
        args: &[CallArg],
        expected_return_ty: Option<&ResolvedType>,
        branch_value: bool,
    ) -> ResolvedType {
        // The payload is checked against the payload type of the `Result` the destination expects, so an
        // integer literal in `Ok(1)` at a `Result[float, str]` destination takes the float type (#1859).
        let expected_sides =
            Self::matching_collection_constructor_args(expected_return_ty, CollectionTypeId::Result, 2);
        let expected_payload = expected_sides
            .and_then(|type_args| type_args.get(usize::from(cid == ConstructorId::Err)))
            .cloned();
        let expected_open_side = expected_sides
            .and_then(|type_args| type_args.get(usize::from(cid == ConstructorId::Ok)))
            .cloned();
        let arg_types = match (expected_payload, args) {
            (Some(expected_payload), [CallArg::Positional(expr)]) => {
                self.call_argument_depth += 1;
                let ty = self.check_expr_with_expected(expr, Some(&expected_payload));
                self.call_argument_depth -= 1;
                // RFC 164: an owned payload takes a clone of a borrowed value, so a borrowed value without one, an
                // unbounded type parameter's included, is refused here rather than left to the build.
                if self.types_compatible(&ty, &expected_payload) {
                    self.refuse_borrowed_payload_without_clone(&ty, &expected_payload, expr.span);
                }
                vec![ty]
            }
            _ => self.check_call_arg_types(args),
        };
        if let Some(never) = Self::never_after_operands(&arg_types) {
            return never;
        }
        // A branch value without a destination leaves its open side to the other branches.
        let enclosing_return = if branch_value {
            None
        } else {
            self.symbols.current_return_type()
        };
        let current_result = enclosing_return.and_then(|ty| match ty {
            ResolvedType::Generic(name, args)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Result) && args.len() >= 2 =>
            {
                Some((args[0].clone(), args[1].clone()))
            }
            _ => None,
        });
        let current_ok = current_result
            .as_ref()
            .map(|(ok_ty, _)| ok_ty.clone())
            .unwrap_or(ResolvedType::Unknown);
        let current_err = current_result
            .as_ref()
            .map(|(_, err_ty)| err_ty.clone())
            .or_else(|| self.current_return_error_type.clone().filter(|_| !branch_value))
            .unwrap_or(ResolvedType::Unknown);
        let inferred_arg = arg_types.first().cloned().unwrap_or(ResolvedType::Unknown);

        // The side the constructor leaves open is the side its destination gives (#1561). A side the
        // call still infers, the callee's own type parameter, stays open here, so the call's type
        // arguments come from all of its arguments before that side is settled (`pick(Err(2), 5)` for
        // `def pick[T](r: Result[T, int], d: T)` builds its `Err` with the `int` that `d` fixes). With no
        // destination side, the side is the enclosing function's.
        let (current_ok, current_err) = match expected_open_side {
            Some(ResolvedType::TypeVar(_) | ResolvedType::CallSiteInfer) if cid == ConstructorId::Ok => {
                (current_ok, ResolvedType::Unknown)
            }
            Some(ResolvedType::TypeVar(_) | ResolvedType::CallSiteInfer) => (ResolvedType::Unknown, current_err),
            Some(side) if !matches!(side, ResolvedType::Unknown) && cid == ConstructorId::Ok => (current_ok, side),
            Some(side) if !matches!(side, ResolvedType::Unknown) => (side, current_err),
            _ => (current_ok, current_err),
        };
        let (ok_ty, err_ty) = if cid == ConstructorId::Ok {
            // `Ok(...)` must reflect the payload type so return checking can catch mismatches against the
            // declared `Result[T, E]`.
            let ok_ty = if current_ok == ResolvedType::Unit
                && matches!(
                    inferred_arg,
                    ResolvedType::Generic(ref name, ref args)
                        if collection_type_id(name.as_str()) == Some(CollectionTypeId::Option)
                            && args.len() == 1
                            && matches!(args[0], ResolvedType::Unknown)
                ) {
                if let [CallArg::Positional(value)] = args {
                    self.record_settled_branch_values(value, &ResolvedType::Unit);
                }
                ResolvedType::Unit
            } else {
                inferred_arg
            };
            (ok_ty, current_err)
        } else {
            // `Err(...)` mirrors the actual error payload while preserving any known enclosing `Ok` type.
            (current_ok, inferred_arg)
        };
        result_ty(ok_ty, err_ty)
    }

    /// Retain a Some destination's union or frozen-string conversion before ordinary payload retention. A diverging
    /// payload prevents constructing any Option value.
    fn check_builtin_some_variant(
        &mut self,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        // `Some(x)` checked against a known `Option[T]` must check `x` against `T`. Without that
        // expectation a Rust call inside it — `Some(Box.new(v))` against a field typed
        // `Option<Box<T>>` — types as its bare `Self` owner and never reconciles with `Box<T>`.
        let expected_inner = expected_return_ty.and_then(|expected| match expected {
            ResolvedType::Generic(name, inner)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Option) && inner.len() == 1 =>
            {
                Some(&inner[0])
            }
            _ => None,
        });
        let inner = match (expected_inner, args) {
            (Some(expected_inner), [CallArg::Positional(expr)]) => {
                self.call_argument_depth += 1;
                let ty = self.check_expr_with_expected(expr, Some(expected_inner));
                self.call_argument_depth -= 1;
                // The constructor is instantiated at the destination's union, or at the destination's
                // own string type for a `FrozenStr` payload: record that parameter as the call's
                // callable fact so lowering carries it and the payload is injected into the wrapper or
                // converted at the argument, as it is for any callable taking that type (#1724, #1794).
                // The call's type is the instantiation, not `Option[payload]`.
                if let Some(destination) = self
                    .some_payload_union_wrapper(&ty, expected_inner)
                    .or_else(|| self.some_payload_string_destination(&ty, expected_inner))
                {
                    self.type_info.record_call_site_callable_params_exact(
                        call_span,
                        &[CallableParam::positional(destination.clone())],
                    );
                    return option_ty(destination);
                }
                ty
            }
            _ => {
                let arg_types = self.check_call_arg_types(args);
                arg_types.first().cloned().unwrap_or(ResolvedType::Unknown)
            }
        };
        if let Some(never) = Self::never_after_operands([&inner]) {
            return never;
        }
        self.retain_body_ir_some_payload(call_span, args, &inner);
        option_ty(inner)
    }

    /// Check the registry-selected core builtin after its call identity has already been retained.
    fn check_builtin_core_call(
        &mut self,
        bid: BuiltinFnId,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        if let Some(argument) = args.iter().find(|argument| !matches!(argument, CallArg::Positional(_))) {
            self.check_call_args(args);
            self.errors.push(crate::diagnostics::CompileError::type_error(
                format!("Builtin `{name}` accepts positional arguments only"), Self::call_arg_expr(argument).span,
            ).with_hint("Pass each builtin argument directly, for example int(value); use names or unpacking only when calling an authored function."));
            return ResolvedType::Unknown;
        }
        match bid {
            BuiltinFnId::IsInstance => self.check_builtin_isinstance(name, args, call_span),
            BuiltinFnId::Print => {
                self.check_print_call_args(name, args);
                ResolvedType::Unit
            }
            BuiltinFnId::Len => self.check_builtin_len(name, args, call_span),
            BuiltinFnId::Sum => self.check_builtin_sum(name, args, call_span),
            BuiltinFnId::Int | BuiltinFnId::Float => self.check_builtin_numeric_conversion(bid, name, args, call_span),
            BuiltinFnId::Abs => self.check_builtin_absolute(name, args, call_span),
            BuiltinFnId::Min | BuiltinFnId::Max => self.check_builtin_min_max(name, args, call_span),
            BuiltinFnId::Str => {
                let arg_types = self.check_call_arg_types(args);
                if args.len() > 1 {
                    self.errors.push(
                        errors::builtin_max_arity(name, 1, args.len(), call_span)
                            .with_hint("Write str() or str(value)."),
                    );
                }
                if let ([arg], [arg_ty]) = (args, arg_types.as_slice()) {
                    self.check_display_operand(errors::DisplayPosition::Str, Self::call_arg_expr(arg), arg_ty);
                }
                ResolvedType::Str
            }
            BuiltinFnId::Bool => self.check_builtin_bool(name, args, call_span),
            BuiltinFnId::Range => self.check_builtin_range(name, args, call_span),
            BuiltinFnId::Enumerate => self.check_builtin_enumerate(name, args, call_span, expected_return_ty),
            BuiltinFnId::Zip => self.check_builtin_zip(name, args, call_span),
            BuiltinFnId::Sorted => self.check_builtin_sorted(name, args, call_span),
            BuiltinFnId::ReadFile | BuiltinFnId::WriteFile => {
                self.check_builtin_file_inputs(bid, name, args, call_span)
            }
            BuiltinFnId::JsonStringify => self.check_builtin_json_stringify(name, args, call_span),
        }
    }

    /// Keep file builtins' fixed arities and Result payloads in the checker before native input borrowing.
    fn check_builtin_file_inputs(
        &mut self,
        builtin: BuiltinFnId,
        name: &str,
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        let arg_types = self.check_call_arg_types(args);
        for (argument, actual) in args.iter().zip(&arg_types) {
            let mut input = actual;
            while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = input {
                input = inner;
            }
            // An argument that failed to check has its error already, as the numeric builtins leave it.
            if !matches!(
                input,
                ResolvedType::Str | ResolvedType::FrozenStr | ResolvedType::Unknown
            ) {
                self.errors.push(
                    errors::type_mismatch("str", &self.diagnostic_type(actual), Self::call_arg_expr(argument).span)
                        .with_hint("Pass a string path and, for write_file, string contents."),
                );
            }
        }
        let writing = builtin == BuiltinFnId::WriteFile;
        let count = if writing { 2 } else { 1 };
        if args.len() != count {
            let hint = if writing {
                "Write write_file(path, text)."
            } else {
                "Write read_file(path)."
            };
            self.errors
                .push(errors::builtin_arity(name, count, args.len(), span).with_hint(hint));
        }
        result_ty(
            if writing { ResolvedType::Unit } else { ResolvedType::Str },
            ResolvedType::Str,
        )
    }

    /// Record the existing unary builtin arity diagnostic, checking all arguments only on a refusal.
    fn builtin_single_argument<'a>(
        &mut self,
        name: &str,
        args: &'a [CallArg],
        span: Span,
    ) -> Option<&'a Spanned<Expr>> {
        if args.len() != 1 {
            self.errors.push(errors::builtin_arity(name, 1, args.len(), span));
            self.check_call_args(args);
            return None;
        }
        args.first().map(Self::call_arg_expr)
    }

    /// Check isinstance's value before resolving its syntactically restricted type target.
    fn check_builtin_isinstance(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        if args.len() != 2 {
            self.errors.push(errors::builtin_arity(name, 2, args.len(), call_span));
            self.check_call_args(args);
            return ResolvedType::Bool;
        }

        let value_expr = Self::call_arg_expr(&args[0]);
        self.check_expr(value_expr);

        let target_expr = Self::call_arg_expr(&args[1]);
        match &target_expr.node {
            Expr::Ident(_) | Expr::Paren(_) => {
                if let Some(target) = self.resolve_isinstance_target(target_expr) {
                    self.type_info.record_isinstance_target(call_span, target);
                }
            }
            _ => {
                self.check_expr(target_expr);
                self.errors
                    .push(errors::type_mismatch("type", "value", target_expr.span));
            }
        }

        ResolvedType::Bool
    }

    /// Select source or native length facts before refusing scalar operands without a length.
    fn check_builtin_len(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        let Some(arg_expr) = self.builtin_single_argument(name, args, call_span) else {
            return ResolvedType::Int;
        };
        let arg_ty = self.check_expr(arg_expr);
        let arg_ty = self.settle_observed_literal(arg_expr, arg_ty);
        // A borrowed receiver is measured by the length hook of the value it borrows, as indexing selects its hook.
        let mut receiver_ty = &arg_ty;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = receiver_ty {
            receiver_ty = inner.as_ref();
        }
        if self.is_user_operator_receiver(receiver_ty) {
            let _ = self.resolve_len_dunder(arg_expr, receiver_ty, call_span);
        } else if self.retain_native_length_call(arg_expr, &arg_ty, call_span) {
            self.retain_open_rust_length_use(arg_expr, call_span);
            return ResolvedType::Int;
        } else if matches!(
            receiver_ty,
            ResolvedType::Int
                | ResolvedType::Float
                | ResolvedType::Numeric(_)
                | ResolvedType::Bool
                | ResolvedType::Unit
                | ResolvedType::Function(..)
                | ResolvedType::TypeToken(_)
        ) || matches!(receiver_ty, ResolvedType::Generic(base, _)
            if base == crate::symbols::UNION_TYPE_NAME
                || matches!(collection_type_id(base), Some(CollectionTypeId::Option | CollectionTypeId::Result | CollectionTypeId::Generator)))
        {
            self.errors.push(
                errors::type_mismatch("value with a length", &self.diagnostic_type(&arg_ty), arg_expr.span).with_hint(
                    "Pass text or a collection to len; unwrap an optional value before measuring its payload.",
                ),
            );
        } else if matches!(arg_ty, ResolvedType::Generic(_, _)) {
            self.defer_open_rust_read(arg_expr, None);
        }
        ResolvedType::Int
    }

    /// Restrict min and max to comparable scalar items of any source a `for` loop can walk.
    fn check_builtin_min_max(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        let Some(arg_expr) = self.builtin_single_argument(name, args, call_span) else {
            return ResolvedType::Unknown;
        };
        let arg_ty = self.check_expr(arg_expr);

        let inner = self.builtin_ordering_item(&arg_ty, arg_expr.span);

        if matches!(inner, ResolvedType::Unknown) {
            self.errors.push(errors::builtin_expects_iterable(
                name,
                &self.diagnostic_type(&arg_ty),
                call_span,
            ));
            return ResolvedType::Unknown;
        }

        // Require comparable scalar element types (keep narrow for now).
        match inner {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::FrozenStr => inner,
            other => {
                self.errors.push(errors::builtin_list_element_type_not_supported(
                    name,
                    &self.diagnostic_type(&other),
                    call_span,
                ));
                ResolvedType::Unknown
            }
        }
    }

    /// Read the item `sorted`, `min` and `max` order: what a `for` loop over the source yields, as `list(source)`
    /// collects it, owned. A source a loop cannot walk, or a Rust value, gives `Unknown`, which the caller refuses.
    fn builtin_ordering_item(&mut self, source: &ResolvedType, span: Span) -> ResolvedType {
        if matches!(source, ResolvedType::RustPath(_)) {
            return ResolvedType::Unknown;
        }
        match self.list_constructor_item_type(source) {
            Some(item) => self.owned_collection_item(item, span),
            None => ResolvedType::Unknown,
        }
    }

    /// Check the builtin truth conversion's admitted scalar and collection operand families.
    fn check_builtin_bool(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        let Some(arg_expr) = self.builtin_single_argument(name, args, call_span) else {
            return ResolvedType::Bool;
        };
        let arg_ty = self.check_expr(arg_expr);

        let ok = matches!(
            arg_ty,
            ResolvedType::Bool
                | ResolvedType::Int
                | ResolvedType::Float
                | ResolvedType::Str
                | ResolvedType::FrozenStr
                | ResolvedType::Bytes
                | ResolvedType::FrozenBytes
                | ResolvedType::Unknown
        ) || matches!(
            &arg_ty,
            ResolvedType::Generic(n, _)
                if matches!(
                    collection_type_id(n.as_str()),
                    Some(
                        CollectionTypeId::List
                            | CollectionTypeId::FrozenList
                            | CollectionTypeId::Dict
                            | CollectionTypeId::FrozenDict
                            | CollectionTypeId::Set
                            | CollectionTypeId::FrozenSet
                            | CollectionTypeId::Tuple
                    )
                )
        ) || matches!(
            arg_ty,
            ResolvedType::FrozenList(_) | ResolvedType::FrozenDict(_, _) | ResolvedType::FrozenSet(_)
        );

        if !ok {
            self.errors.push(errors::builtin_bool_type_not_supported(
                &self.diagnostic_type(&arg_ty),
                call_span,
            ));
        }
        ResolvedType::Bool
    }

    /// Infer enumerate's first iterable item and still check extra arguments after an arity diagnostic.
    fn check_builtin_enumerate(
        &mut self,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        if args.len() != 1 {
            self.errors.push(errors::builtin_arity(name, 1, args.len(), call_span));
        }
        // enumerate(xs) -> list[(int, T)]
        let mut inner_ty = ResolvedType::Unknown;
        if let Some(arg) = args.first() {
            let expression = Self::call_arg_expr(arg);
            let context = self.enumeration_source_context(expression, expected_return_ty);
            let errors_before = self.errors.len();
            let iter_ty = self.check_expr_with_expected(expression, context.as_ref());
            let iter_ty = self.settled_empty_collection_receiver(expression).unwrap_or(iter_ty);
            let iter_ty = self.settle_observed_literal(expression, iter_ty);
            match &iter_ty {
                ResolvedType::Generic(name, type_args)
                    if (name == surface_types::as_str(SurfaceTypeId::Vec)
                        || matches!(
                            collection_type_id(name.as_str()),
                            Some(CollectionTypeId::List | CollectionTypeId::FrozenList)
                        ))
                        && !type_args.is_empty() =>
                {
                    inner_ty = type_args[0].clone();
                }
                ResolvedType::Str | ResolvedType::FrozenStr => {
                    inner_ty = ResolvedType::Str;
                }
                ResolvedType::Bytes | ResolvedType::FrozenBytes => {
                    inner_ty = ResolvedType::Int;
                }
                _ => {
                    // Native iterables expose their item through the same checked protocol as a loop;
                    // leaving it unknown hides the actual enumerable carrier from Body IR admission.
                    inner_ty = self.infer_iterator_element_type_from_expr(expression, &iter_ty);
                }
            }
            if self.errors.len() == errors_before && super::super::literal_carriers::literal_type_has_unknown(&inner_ty)
            {
                self.errors.push(
                    errors::type_param_not_determined(name, "item", "the iterable argument", expression.span)
                        .with_hint(
                            "Annotate the source collection's element or key type before passing it to enumerate.",
                        ),
                );
            }
        }
        for argument in args.iter().skip(1) {
            self.check_expr(Self::call_arg_expr(argument));
        }
        list_ty(ResolvedType::Tuple(vec![ResolvedType::Int, inner_ty]))
    }

    /// Feed an expected indexed item's type into a literal or unshadowed collection constructor. Ordinary calls
    /// keep their declared result, and dictionary values continue inferring independently of their enumerated keys.
    fn enumeration_source_context(
        &self,
        expression: &Spanned<Expr>,
        expected: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let [pair] = Self::matching_collection_constructor_args(expected, CollectionTypeId::List, 1)? else {
            return None;
        };
        let [ResolvedType::Int, item] = pair.tuple_elements()? else {
            return None;
        };
        let collection = match &expression.node {
            Expr::Paren(inner) => return self.enumeration_source_context(inner, expected),
            Expr::List(_) => CollectionTypeId::List,
            Expr::Set(_) => CollectionTypeId::Set,
            Expr::Dict(_) => CollectionTypeId::Dict,
            Expr::Call(callee, _, _) => {
                let Expr::Ident(name) = &callee.node else { return None };
                if self.has_non_builtin_call_root_binding(name) {
                    return None;
                }
                collection_type_id(name)?
            }
            _ => return None,
        };
        match collection {
            CollectionTypeId::List => Some(list_ty(item.clone())),
            CollectionTypeId::Set => Some(set_ty(item.clone())),
            CollectionTypeId::Dict => Some(dict_ty(item.clone(), ResolvedType::Unknown)),
            _ => None,
        }
    }

    /// Retain zip's two checked item types, preserving diagnostics and unknown slots for refused inputs.
    fn check_builtin_zip(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        self.note_lazy_result_body();
        let arg_types = self.check_call_arg_types(args);
        if args.len() != 2 {
            self.errors.push(errors::builtin_arity(name, 2, args.len(), call_span));
        }
        let mut item_types = Vec::with_capacity(2);
        for (index, arg_type) in arg_types.iter().take(2).enumerate() {
            if let Some(item_type) = arg_type.builtin_zip_item_type() {
                item_types.push(item_type.clone());
            } else {
                self.errors.push(errors::builtin_zip_argument_not_supported(
                    index + 1,
                    &self.diagnostic_type(arg_type),
                    Self::call_arg_expr(&args[index]).span,
                ));
                item_types.push(ResolvedType::Unknown);
            }
        }
        item_types.resize(2, ResolvedType::Unknown);
        let pair_ty = ResolvedType::Tuple(item_types);
        ResolvedType::Generic(core_traits::as_str(TraitId::Iterator).to_string(), vec![pair_ty])
    }

    /// Require the ordering contract of the items a `for` loop over the source walks, including a direct type
    /// parameter's active Ord bound, and return the list of those items in order.
    fn check_builtin_sorted(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        let Some(arg_expr) = self.builtin_single_argument(name, args, call_span) else {
            return ResolvedType::Unknown;
        };
        let arg_ty = self.check_expr(arg_expr);

        let inner = self.builtin_ordering_item(&arg_ty, arg_expr.span);

        if matches!(inner, ResolvedType::Unknown) {
            self.errors.push(errors::builtin_expects_iterable(
                name,
                &self.diagnostic_type(&arg_ty),
                call_span,
            ));
            return ResolvedType::Unknown;
        }

        // Float lists use their partial order. Other elements need a supported Ord relation or, for a direct
        // type parameter, its active Ord bound; an unresolved ordering relation is refused (#1881).
        if matches!(inner, ResolvedType::Float)
            || self.derive_support(&inner, DeriveId::Ord) == DeriveSupport::Supported
        {
            return list_ty(inner);
        }
        if let Some(placeholder) = self.generic_placeholder_name(&inner)
            && self.active_type_param_satisfies_builtin_bound(placeholder, TraitId::Ord)
        {
            return list_ty(inner);
        }
        if self.generic_placeholder_name(&inner).is_some() {
            self.errors.push(errors::builtin_list_element_type_not_supported(
                name,
                &self.diagnostic_type(&inner),
                call_span,
            ));
            return ResolvedType::Unknown;
        }
        let holder = match self.derive_support(&inner, DeriveId::Ord) {
            DeriveSupport::Missing(holder) => holder,
            DeriveSupport::Supported | DeriveSupport::Unknown => inner.clone(),
        };
        let holder_is_declared = self.is_user_operator_receiver(&holder);
        let error = errors::sorted_element_not_ordered(
            &self.diagnostic_type(&inner),
            &self.diagnostic_type(&holder),
            holder_is_declared,
            call_span,
        );
        self.errors
            .push(self.explain_operator_only_comparison(error, &holder, DeriveId::Ord));
        // The result keeps its list type, so the refusal is reported once rather than again where it is used.
        list_ty(inner)
    }

    /// Require a serialization form for the observed value, settling only proven empty or absent literal holes.
    fn check_builtin_json_stringify(&mut self, name: &str, args: &[CallArg], call_span: Span) -> ResolvedType {
        let Some(arg_expr) = self.builtin_single_argument(name, args, call_span) else {
            return ResolvedType::Str;
        };
        // The value is written as JSON, so its type needs a `Serialize` form.
        let arg_ty = self.check_expr(arg_expr);
        let arg_ty = self.settle_observed_literal(arg_expr, arg_ty);
        if matches!(arg_ty, ResolvedType::TypeToken(_)) {
            self.errors.push(errors::type_token_operation_not_supported(
                "serialization",
                arg_expr.span,
            ));
            return ResolvedType::Str;
        }
        if let Some(holder) = self.value_type_without_serialize_form(&arg_ty) {
            self.errors.push(errors::json_stringify_value_lacks_serialize(
                &self.diagnostic_type(&arg_ty),
                self.diagnostic_nominal_name(&holder),
                arg_expr.span,
            ));
        }
        ResolvedType::Str
    }

    /// Check the selected surface constructor, declining surface types without a constructor policy here.
    fn check_builtin_surface_constructor(
        &mut self,
        tid: SurfaceTypeId,
        args: &[CallArg],
        call_span: Span,
    ) -> Option<ResolvedType> {
        match tid {
            SurfaceTypeId::Json | SurfaceTypeId::Query => {
                Some(self.check_json_query_constructor_call(tid, args, call_span))
            }
            SurfaceTypeId::Mutex | SurfaceTypeId::RwLock => {
                let inner = if let Some(arg) = args.first() {
                    self.check_expr(Self::call_arg_expr(arg))
                } else {
                    ResolvedType::Unknown
                };
                Some(ResolvedType::Generic(
                    surface_types::as_str(tid).to_string(),
                    vec![inner],
                ))
            }
            SurfaceTypeId::Semaphore | SurfaceTypeId::Barrier => {
                self.check_call_args(args);
                Some(ResolvedType::Named(surface_types::as_str(tid).to_string()))
            }
            _ => None,
        }
    }

    /// Validate collection constructor forms before retaining their selected construction identity.
    fn check_builtin_collection_constructor(
        &mut self,
        cid: CollectionTypeId,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        if matches!(
            cid,
            CollectionTypeId::Set | CollectionTypeId::List | CollectionTypeId::Dict
        ) && args.len() > 1
        {
            self.check_call_args(args);
            self.errors
                .push(errors::builtin_max_arity(name, 1, args.len(), call_span));
            return Some(ResolvedType::Unknown);
        }
        if matches!(
            cid,
            CollectionTypeId::FrozenList | CollectionTypeId::FrozenDict | CollectionTypeId::FrozenSet
        ) {
            // A frozen collection is a `const` value; the language defines no constructor call for one, so the
            // call is refused here rather than typed `Unknown` and left for the build to reject (#1719).
            self.check_call_args(args);
            let (type_params, literal) = if cid == CollectionTypeId::FrozenDict {
                ("[K, V]", "{...}")
            } else {
                ("[T]", "[...]")
            };
            let canonical = format!("{}{type_params}", collections::as_str(cid));
            self.errors.push(errors::frozen_collection_has_no_constructor(
                name, &canonical, literal, call_span,
            ));
            return Some(ResolvedType::Unknown);
        }
        match cid {
            CollectionTypeId::Dict => Some(self.check_builtin_dict_constructor(args, call_span, expected_return_ty)),
            CollectionTypeId::List => {
                Some(self.check_builtin_list_constructor(name, args, call_span, expected_return_ty))
            }
            CollectionTypeId::Set => Some(self.check_builtin_set_constructor(args, call_span, expected_return_ty)),
            _ => None,
        }
    }

    /// Check a conversion source once, giving an empty literal the matching result's element or entry types.
    ///
    /// A populated source keeps its own inferred type. For `set([])`, the empty source is still a list.
    fn check_collection_constructor_source(
        &mut self,
        arg: &Spanned<Expr>,
        constructor: CollectionTypeId,
        expected: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let mut literal = &arg.node;
        while let Expr::Paren(inner) = literal {
            literal = &inner.node;
        }
        let arity = match literal {
            Expr::Dict(entries) if entries.is_empty() && constructor == CollectionTypeId::Dict => 2,
            Expr::List(entries) if entries.is_empty() && constructor != CollectionTypeId::Dict => 1,
            _ => return Some(self.check_expr(arg)),
        };
        let hint = match Self::matching_collection_constructor_args(expected, constructor, arity) {
            Some([element]) if *element != ResolvedType::Unknown => list_ty(element.clone()),
            Some([key, value]) if *key != ResolvedType::Unknown && *value != ResolvedType::Unknown => {
                dict_ty(key.clone(), value.clone())
            }
            _ => {
                self.errors
                    .push(errors::empty_collection_source_has_no_type(constructor, arg.span));
                return None;
            }
        };
        Some(self.check_expr_with_expected(arg, Some(&hint)))
    }

    /// Retain dictionary construction only after a valid dictionary source or contextual empty constructor.
    fn check_builtin_dict_constructor(
        &mut self,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let cid = CollectionTypeId::Dict;
        // `dict(source)` copies a dict, so its source is a dict; the constructor identity is recorded for
        // lowering so the call never reaches emission as an ordinary function named `dict` (#1852).
        let (key_ty, val_ty) = if let Some(arg) = args.first() {
            let arg_expr = Self::call_arg_expr(arg);
            let Some(arg_ty) = self.check_collection_constructor_source(arg_expr, cid, expected_return_ty) else {
                return ResolvedType::Unknown;
            };
            match &arg_ty {
                ResolvedType::Generic(name, type_args)
                    if collection_type_id(name.as_str()) == Some(CollectionTypeId::Dict) && type_args.len() >= 2 =>
                {
                    (type_args[0].clone(), type_args[1].clone())
                }
                ResolvedType::Unknown => (ResolvedType::Unknown, ResolvedType::Unknown),
                other => {
                    self.errors.push(errors::type_mismatch(
                        &format!("{}[K, V]", collections::as_str(cid)),
                        &self.diagnostic_type(other),
                        arg_expr.span,
                    ));
                    return ResolvedType::Unknown;
                }
            }
        } else if let Some(type_args) = Self::matching_collection_constructor_args(expected_return_ty, cid, 2) {
            (type_args[0].clone(), type_args[1].clone())
        } else {
            (ResolvedType::Unknown, ResolvedType::Unknown)
        };
        self.type_info.record_resolved_collection_constructor(call_span, cid);
        dict_ty(key_ty, val_ty)
    }

    /// Collect list items through the same checked iteration facts as a loop, retaining the constructor identity.
    fn check_builtin_list_constructor(
        &mut self,
        name: &str,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let cid = CollectionTypeId::List;
        // `list(source)` collects exactly the items `for item in source` yields, so the element type
        // comes from the same iteration rule a loop header uses. The constructor identity is recorded
        // for lowering so the call never reaches emission as an ordinary function named `list` (#1464).
        let elem_ty = if let Some(arg) = args.first() {
            let arg_expr = Self::call_arg_expr(arg);
            let Some(arg_ty) = self.check_collection_constructor_source(arg_expr, cid, expected_return_ty) else {
                return ResolvedType::Unknown;
            };
            // A Rust value iterates through its retained `IntoIterator` hooks, as in a loop header.
            let item_ty = match &arg_ty {
                ResolvedType::RustPath(_) => Some(self.infer_iterator_element_type_from_expr(arg_expr, &arg_ty))
                    .filter(|item| *item != ResolvedType::Unknown),
                _ => self.list_constructor_item_type(&arg_ty),
            };
            let Some(elem_ty) = item_ty else {
                self.errors.push(errors::builtin_expects_iterable(
                    name,
                    &self.diagnostic_type(&arg_ty),
                    call_span,
                ));
                return ResolvedType::Unknown;
            };
            self.owned_collection_item(elem_ty, arg_expr.span)
        } else if let Some(type_args) = Self::matching_collection_constructor_args(expected_return_ty, cid, 1) {
            type_args[0].clone()
        } else {
            ResolvedType::Unknown
        };
        self.type_info.record_resolved_collection_constructor(call_span, cid);
        list_ty(elem_ty)
    }

    /// Type a set conversion from the items a `for` loop over its source yields, require them hashable, and retain the
    /// construction.
    fn check_builtin_set_constructor(
        &mut self,
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let cid = CollectionTypeId::Set;
        let elem_ty = if let Some(arg) = args.first() {
            let arg_expr = Self::call_arg_expr(arg);
            let Some(arg_ty) = self.check_collection_constructor_source(arg_expr, cid, expected_return_ty) else {
                return ResolvedType::Unknown;
            };
            let source_elem_ty = match &arg_ty {
                ResolvedType::Generic(name, type_args)
                    if name == surface_types::as_str(SurfaceTypeId::Vec) && !type_args.is_empty() =>
                {
                    type_args[0].clone()
                }
                // A Rust value iterates through its retained `IntoIterator` hooks, as for `list(source)`.
                ResolvedType::RustPath(_) => {
                    let item_ty = self.infer_iterator_element_type_from_expr(arg_expr, &arg_ty);
                    if item_ty == ResolvedType::Unknown {
                        self.errors.push(errors::builtin_expects_iterable(
                            "set",
                            &self.diagnostic_type(&arg_ty),
                            call_span,
                        ));
                        return ResolvedType::Unknown;
                    }
                    self.owned_collection_item(item_ty, arg_expr.span)
                }
                // `set(source)` collects exactly the items `for item in source` yields, as `list(source)` does:
                // a frozen set's elements, a dictionary's keys, a generator's values.
                _ => match self.list_constructor_item_type(&arg_ty) {
                    Some(item_ty) => self.owned_collection_item(item_ty, arg_expr.span),
                    None => {
                        self.errors.push(errors::builtin_expects_iterable(
                            "set",
                            &self.diagnostic_type(&arg_ty),
                            call_span,
                        ));
                        return ResolvedType::Unknown;
                    }
                },
            };
            // `set(source)` hashes every item of its source (#1758).
            self.refuse_unhashable_collection_member(HashedCollectionRole::SetElement, &source_elem_ty, arg_expr.span);
            source_elem_ty
        } else if let Some(type_args) = Self::matching_collection_constructor_args(expected_return_ty, cid, 1) {
            type_args[0].clone()
        } else {
            ResolvedType::Unknown
        };
        self.type_info.record_resolved_collection_constructor(call_span, cid);
        set_ty(elem_ty)
    }
}

#[cfg(test)]
mod tests {
    use super::TypeChecker;
    use crate::symbols::ResolvedType;
    use crate::typechecker::helpers::{dict_ty, list_ty, set_ty};

    /// Builtin inputs outside the language are refused before lowering, each with its own refusal or alternative.
    #[test]
    fn builtin_inputs_are_checked_before_lowering() -> Result<(), Box<dyn std::error::Error>> {
        const POSITIONAL: &str = "accepts positional arguments only";
        for (expression, expected) in [
            ("len(() => 1)", "Pass text or a collection to len"),
            ("len(None)", "Pass text or a collection to len"),
            ("len(Some(1))", "Pass text or a collection to len"),
            ("sum(values=[1])", POSITIONAL),
            ("sum([\"x\"])", "sum adds int, float"),
            ("sum([[1]])", "sum adds int, float"),
            ("int([1])", "Pass a number, a bool or numeric text to int(...)"),
            ("float([1])", "Pass a number, a bool or numeric text to float(...)"),
            ("range(1.5)", "a float bound is not part of range"),
            ("range(\"3\")", "Pass int bounds to range(...)"),
            ("range(true)", "Write int(flag)"),
            ("str(1, 2)", "Write str() or str(value)."),
            ("1.0.sin(1)", "sin"),
            ("1.0.powi(1.0)", "powi"),
            ("read_file()", "Write read_file(path)."),
            ("read_file([1])", "Pass a string path"),
            ("write_file(1, \"text\")", "Pass a string path"),
            ("write_file(\"path\")", "Write write_file(path, text)."),
            ("int(*(1,))", POSITIONAL),
            ("print(*(1,))", POSITIONAL),
        ] {
            let errors = refused(expression)?;
            assert!(
                errors.iter().any(|error| error.message.contains(expected)
                    || error.hints().iter().any(|hint| hint.contains(expected))),
                "{expression}: expected `{expected}` in {errors:?}"
            );
        }
        for expression in [
            "sum([1, 2])",
            "sum([true, false])",
            "sum([])",
            "abs(-2)",
            "int()",
            "float()",
            "int(2u8)",
            "float(2u8)",
            "int(\"2\")",
            "float(\"2.5\")",
            "range(3)",
            "range(1, 3, 1)",
        ] {
            let source = format!("def observe() -> None:\n    value = {expression}\n");
            let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
            let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            TypeChecker::new()
                .check_test_program(&program)
                .map_err(|errors| format!("{expression}: {errors:?}"))?;
        }
        Ok(())
    }

    /// The errors that refuse `value = {expression}` in a function.
    fn refused(expression: &str) -> Result<Vec<crate::diagnostics::CompileError>, Box<dyn std::error::Error>> {
        let source = format!("def observe() -> None:\n    value = {expression}\n");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        Ok(TypeChecker::new()
            .check_test_program(&program)
            .err()
            .ok_or_else(|| format!("unchecked builtin input accepted: {expression}"))?)
    }

    /// A file builtin's argument that already failed to check gets no second "expected str" error, as the numeric
    /// builtins give none.
    #[test]
    fn a_file_builtin_adds_no_error_to_an_argument_that_failed() -> Result<(), Box<dyn std::error::Error>> {
        for expression in ["read_file(missing)", "write_file(\"path\", missing)"] {
            let errors = refused(expression)?;
            assert_eq!(errors.len(), 1, "{expression}: {errors:?}");
            assert!(!errors[0].message.contains("str"), "{expression}: {errors:?}");
        }
        Ok(())
    }

    /// A function that counts the items it takes as `parameter`, and a `main` that passes it `constructor`.
    fn counting(parameter: &str, constructor: &str) -> String {
        format!(
            "def count(items: {parameter}) -> int:\n    return len(items)\n\n\ndef main() -> None:\n    \
             println(count({constructor}))\n"
        )
    }

    /// The type the checker publishes for the last `constructor` call of `source`, which it must accept.
    fn published_type(source: &str, constructor: &str) -> Result<Option<ResolvedType>, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let start = source
            .rfind(constructor)
            .ok_or_else(|| format!("the source has no `{constructor}` call"))?;
        let published = &checker.type_info.expressions.expr_types;
        Ok(published
            .iter()
            .find(|(span, _)| span.start == start && span.end == start + constructor.len())
            .map(|(_, ty)| ty.clone()))
    }

    /// An empty constructor passed to a borrowed parameter takes its type arguments from the referent, as for an
    /// owned parameter.
    #[test]
    fn an_empty_constructor_passed_to_a_borrowed_parameter_takes_the_referent_s_type_arguments()
    -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            ("set()", "set[str]", set_ty(ResolvedType::Str)),
            ("list()", "list[str]", list_ty(ResolvedType::Str)),
            (
                "dict()",
                "dict[str, int]",
                dict_ty(ResolvedType::Str, ResolvedType::Int),
            ),
        ];
        for (constructor, owned, expected) in cases {
            for parameter in [owned.to_string(), format!("Borrowed[{owned}]")] {
                assert_eq!(
                    published_type(&counting(&parameter, constructor), constructor)?,
                    Some(expected.clone()),
                    "`{constructor}` passed as `{parameter}`"
                );
            }
        }
        Ok(())
    }
}
