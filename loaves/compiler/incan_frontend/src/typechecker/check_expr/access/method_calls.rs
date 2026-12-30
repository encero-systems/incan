//! Method call checking entry points, receiver mutation checks, and builtin method argument expectations.

use super::{
    CallArg, CollectionTypeId, CompileError, EnumVariantInstantiation, Expr, HashMap, IdentKind, MemberBindingSurface,
    MethodArgumentContext, MethodCallSite, Receiver, ReceiverChange, ResolvedType, SelfMutation, Span, Spanned,
    SymbolKind, Type, TypeArgumentOrigin, TypeChecker, TypeInfo, collection_type_id, errors, substitute_resolved_type,
    type_param_subst_map,
};
use crate::diagnostics::errors::HookUse;
use crate::typechecker::check_expr::calls::ResolvedCallSite;
use crate::typechecker::receiver_change::ReceiverUse;
use crate::typechecker::undetermined_type_params::{OpenConstruction, written_arguments, written_expression};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;

impl TypeChecker {
    /// Validate the RFC 006 `Generator[T].map(fn)` helper and return the mapped element type.
    pub(super) fn generator_map_return_type(
        &mut self,
        elem: &ResolvedType,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        span: Span,
    ) -> ResolvedType {
        if args.len() != 1 {
            self.errors.push(errors::type_mismatch(
                "one callable argument",
                &format!("{} argument(s)", args.len()),
                span,
            ));
            return ResolvedType::Unknown;
        }

        let Some(arg_ty) = arg_types.first() else {
            return ResolvedType::Unknown;
        };
        let signature = arg_ty.stored_callable_signature().unwrap_or(arg_ty);
        let ResolvedType::Function(params, ret) = signature else {
            self.errors.push(errors::type_mismatch(
                &format!("({}) -> _", self.diagnostic_type(elem)),
                &self.diagnostic_type(arg_ty),
                span,
            ));
            return ResolvedType::Unknown;
        };
        let [param] = params.as_slice() else {
            self.errors.push(errors::type_mismatch(
                "one-parameter callable",
                &format!("{}-parameter callable", params.len()),
                span,
            ));
            return ResolvedType::Unknown;
        };
        if arg_ty.stored_callable_requires_mut()
            || param.is_mut
            || !param.kind.accepts_position()
            || !self.types_compatible(elem, &param.ty)
        {
            self.errors.push(self.type_mismatch(&param.ty, elem, span));
        }
        ret.as_ref().clone()
    }

    /// Validate the RFC 006 `Generator[T].filter(predicate)` helper.
    pub(super) fn validate_generator_filter_arg(
        &mut self,
        elem: &ResolvedType,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        span: Span,
    ) {
        if args.len() != 1 {
            self.errors.push(errors::type_mismatch(
                "one callable argument",
                &format!("{} argument(s)", args.len()),
                span,
            ));
            return;
        }

        let Some(arg_ty) = arg_types.first() else {
            return;
        };
        let signature = arg_ty.stored_callable_signature().unwrap_or(arg_ty);
        let ResolvedType::Function(params, ret) = signature else {
            self.errors.push(errors::type_mismatch(
                &format!("({}) -> bool", self.diagnostic_type(elem)),
                &self.diagnostic_type(arg_ty),
                span,
            ));
            return;
        };
        let [param] = params.as_slice() else {
            self.errors.push(errors::type_mismatch(
                "one-parameter callable",
                &format!("{}-parameter callable", params.len()),
                span,
            ));
            return;
        };
        if arg_ty.stored_callable_requires_mut()
            || param.is_mut
            || !param.kind.accepts_position()
            || !self.types_compatible(elem, &param.ty)
        {
            self.errors.push(self.type_mismatch(&param.ty, elem, span));
        }
        if !self.types_compatible(ret, &ResolvedType::Bool) {
            self.errors
                .push(errors::type_mismatch("bool", &self.diagnostic_type(ret), span));
        }
    }

    /// Validate the RFC 006 `Generator[T].take(count)` helper.
    pub(super) fn validate_generator_take_arg(&mut self, args: &[CallArg], arg_types: &[ResolvedType], span: Span) {
        if args.len() != 1 {
            self.errors.push(errors::type_mismatch(
                "one int argument",
                &format!("{} argument(s)", args.len()),
                span,
            ));
            return;
        }
        if let Some(arg_ty) = arg_types.first()
            && !self.types_compatible(arg_ty, &ResolvedType::Int)
        {
            self.errors
                .push(errors::type_mismatch("int", &self.diagnostic_type(arg_ty), span));
        }
    }

    /// Type-check a method call (`base.method(args...)`) and return the method's return type. Native boxed variants
    /// validate their semantic payload before the retained Box construction restores exact Rust storage.
    pub(in crate::typechecker::check_expr) fn check_method_call(
        &mut self,
        base: &Spanned<Expr>,
        method: &str,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
    ) -> ResolvedType {
        self.check_method_call_with_expected(base, method, type_args, args, span, None)
    }

    /// Refuse a call or hook that changes the value `base` evaluates to where that value cannot change (#1561, #1723).
    ///
    /// - A place rooted at `self` in a plain-`self` method: the generated code borrows the receiver shared, so the
    ///   build would refuse the write; the refusal names the receiver to declare. Where `used` is an index assignment,
    ///   the place is already refused as an assignment.
    /// - A place rooted at a binding declared without `mut`, a parameter not marked `mut`, or a Callable's copy of a
    ///   captured local ([`Self::refuse_change_through_read_only_binding`]). A generator's methods advance it but take
    ///   it by value, which a binding declared without `mut` hands over, so they are left alone.
    ///
    /// `used` names what the author wrote: a refusal reached through an operator quotes that operator and its hook.
    pub(in crate::typechecker) fn refuse_receiver_change(
        &mut self,
        base: &Spanned<Expr>,
        base_ty: &ResolvedType,
        method: &str,
        used: ReceiverUse,
        span: Span,
    ) {
        if used != ReceiverUse::IndexAssign
            && let Some(place) = Self::self_rooted_place(base)
        {
            let written = used.written(&place);
            let mutation = match written.as_deref() {
                Some(written) => SelfMutation::OperatorHook(HookUse { written, hook: method }),
                None => SelfMutation::MutatingCall { callee: method },
            };
            self.reject_write_through_immutable_self(&place, mutation, span);
        }
        let generator = matches!(base_ty, ResolvedType::Generic(name, _)
            if collection_type_id(name.as_str()) == Some(CollectionTypeId::Generator));
        if !generator {
            let written = Self::written_place(base).and_then(|place| used.written(&place));
            let hook = written.as_deref().map(|written| HookUse { written, hook: method });
            self.refuse_change_through_read_only_binding(base, hook, span);
        }
    }

    /// Record the call at `span` when the receiver's source type declares `method` only with `mut self`.
    ///
    /// Only the type's own declarations answer, after resolving a method alias; a method a trait provides reaches
    /// lowering through its trait dispatch fact, which carries the receiver itself. Builtin receivers and unknown
    /// methods are not recorded.
    pub(super) fn record_mutable_receiver_method_call(&mut self, base_ty: &ResolvedType, method: &str, span: Span) {
        let type_name = match base_ty {
            ResolvedType::Named(name) => name,
            ResolvedType::Generic(name, _) if collection_type_id(name.as_str()).is_none() => name,
            _ => return,
        };
        let Some((declared, _)) = self.declared_method_receivers_and_adoptions(type_name, method) else {
            return;
        };
        if !declared.is_empty() && declared.iter().all(|receiver| *receiver == Some(Receiver::Mutable)) {
            self.type_info.calls.mutable_receiver_method_calls.insert(span);
        }
    }

    /// Check what a selected call of `method` does to the value `base` evaluates to: the one receiver step for a method
    /// call and for every operator hook (`base[key]`, `base[key] = value`, `len(base)`, `item in base`, a condition,
    /// `for item in base`, `base(...)`, unary and binary operators); `used` says which the author wrote.
    ///
    /// A call whose declarations all change the receiver is refused where the receiver cannot change
    /// ([`Self::refuse_receiver_change`]); a source method declared only `mut self` is recorded for lowering; and a
    /// change to a caller-visible `mut` parameter or view is noted for its callers. It runs after selection, since a
    /// selected Rust signature supplies the receiver's passing mode.
    pub(in crate::typechecker) fn check_receiver_change(
        &mut self,
        base: &Spanned<Expr>,
        base_ty: &ResolvedType,
        method: &str,
        used: ReceiverUse,
        span: Span,
    ) {
        if self.method_receiver_change(base_ty, method, span) == ReceiverChange::Changes {
            self.refuse_receiver_change(base, base_ty, method, used, span);
        }
        self.record_mutable_receiver_method_call(base_ty, method, span);
        self.note_mut_param_method_call(base, base_ty, method, span);
    }

    /// Classify a checked member-call receiver without recovering ownership from its spelling.
    ///
    /// The identifier resolution fact is authoritative for type expressions. `TypeToken[T]` results support
    /// type-owned dispatch, including checked classmethod receiver values.
    pub(super) fn checked_member_receiver_surface(
        &self,
        base: &Spanned<Expr>,
        base_ty: &ResolvedType,
    ) -> MemberBindingSurface {
        if matches!(base_ty, ResolvedType::TypeToken(_))
            || matches!(
                self.type_info.ident_kind(base.span),
                Some(IdentKind::TypeName | IdentKind::Trait)
            )
        {
            return MemberBindingSurface::Type;
        }
        match &base.node {
            Expr::Paren(inner) | Expr::Index(inner, _) => self.checked_member_receiver_surface(inner, base_ty),
            _ => MemberBindingSurface::Instance,
        }
    }

    /// Type-check the consuming read of one compiler-managed C output slot.
    pub(super) fn check_c_abi_output_slot_take(
        &mut self,
        base: &Spanned<Expr>,
        method: &str,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
    ) -> Option<ResolvedType> {
        if method != "take" {
            return None;
        }
        let Expr::Ident(local_name) = &base.node else {
            return None;
        };
        let slot_identity = self
            .symbols
            .lookup(local_name)
            .and_then(|symbol_id| self.symbols.get(symbol_id))
            .and_then(|symbol| match &symbol.kind {
                SymbolKind::Variable(variable) => match &variable.ty {
                    ResolvedType::Named(identity)
                        if incan_lang::lang::c_abi::parse_output_slot_type_identity(identity).is_some() =>
                    {
                        Some(identity.clone())
                    }
                    _ => None,
                },
                _ => None,
            });
        let slot = slot_identity.as_deref().and_then(|identity| {
            self.type_info
                .c_abi
                .output_slots
                .iter()
                .find(|slot| slot.identity == identity)
                .cloned()
        });
        let Some(slot) = slot else {
            if self.pending_c_abi_output_slots.contains_key(local_name) {
                self.errors.push(CompileError::type_error(
                    format!("C output slot `{local_name}` must be passed to a checked raw C call before take()"),
                    span,
                ));
                return Some(ResolvedType::Unknown);
            }
            return None;
        };
        if self.closure_depth > slot.closure_depth {
            self.errors.push(CompileError::type_error(
                "C output slots cannot be captured outside their creating frame".to_string(),
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        if !type_args.is_empty() || !args.is_empty() {
            self.errors.push(CompileError::type_error(
                "C output slot take() accepts no type or value arguments".to_string(),
                span,
            ));
            self.check_call_args(args);
            return Some(ResolvedType::Unknown);
        }
        let Some(slot_identity) = slot_identity else {
            return Some(ResolvedType::Unknown);
        };
        if self.consumed_c_abi_output_slots.contains_key(&slot_identity) {
            self.errors.push(CompileError::type_error(
                format!("C output slot `{local_name}` may be consumed by take() only once"),
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        if !self.available_c_abi_output_slots.contains(&slot_identity) {
            self.errors.push(CompileError::type_error(
                format!(
                    "C output slot `{local_name}` is not readable on this path; guard take() with a declared {}.{} outcome",
                    slot.binding, slot.symbol
                ),
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        // The closed receiver is a permitted slot read; retain its ordinary canonical binding facts too.
        let receiver_span = base.span;
        let inserted = self.c_abi_raw_argument_spans.insert(receiver_span);
        self.check_expr(base);
        if inserted {
            self.c_abi_raw_argument_spans.remove(&receiver_span);
        }
        self.candidate_set_write(|checker| &mut checker.available_c_abi_output_slots, &slot_identity);
        self.available_c_abi_output_slots.remove(&slot_identity);
        self.candidate_map_write(|checker| &mut checker.consumed_c_abi_output_slots, &slot_identity);
        self.consumed_c_abi_output_slots.insert(slot_identity, span);
        self.type_info
            .c_abi
            .bridge_calls
            .push(crate::typechecker::type_info::CAbiBridgeCall {
                span,
                operation: incan_semantics_core::body_ir::CheckedBridgeOperation::TakeOutputSlot,
                slot_identity: Some(slot.identity.clone()),
            });
        Some(Self::c_raw_call_type(&slot.binding, &slot.value))
    }

    /// Resolve a declared enum variant using explicit receiver arguments first, then a same-declaration destination.
    /// Imported aliases and module-qualified names use retained identities rather than matching display spellings.
    ///
    /// A variant payload is declared in the enum's own vocabulary — `Items(list[Elem])` — and that vocabulary is bound
    /// nowhere at a construction site. A model constructor can recover from this by falling back to the supplied
    /// value's own checked type, because the site inferred one. A variant payload has nothing to fall back to:
    /// `Holder.Items([])` checks the literal as `Unknown`, and only the destination says what `Elem` is here. So the
    /// declared payload must be substituted through the enum's arguments instead.
    ///
    /// The destination is the *immediate* expected type, never the enclosing function's return type read directly.
    /// That distinction is what keeps this sound: a function returning `Holder[Picked]` may legitimately build a
    /// `Holder[str]` for a local, and there the local's own annotation is the expectation. Only a same-declaration,
    /// arity-matching instantiation is usable — anything else would substitute one declaration's parameters with
    /// another's arguments — so every other shape yields `None` and leaves the unsubstituted behavior in place.
    ///
    /// See #1516, and #1507 for the model half of the same defect.
    pub(super) fn enum_variant_construction_instantiation(
        &mut self,
        base_ty: &ResolvedType,
        method: &str,
        expected_return_ty: Option<&ResolvedType>,
        span: Span,
    ) -> Option<EnumVariantInstantiation> {
        let (enum_name, explicit_arguments) = match base_ty {
            ResolvedType::Named(name) => (name, None),
            ResolvedType::Generic(name, arguments) => (name, Some(arguments)),
            _ => return None,
        };
        let Some(TypeInfo::Enum(enum_info)) = self.lookup_semantic_type_info(enum_name) else {
            return None;
        };
        if !enum_info.variants.iter().any(|variant| variant == method)
            && !enum_info.variant_aliases.contains_key(method)
        {
            return None;
        }
        let arguments = if let Some(arguments) = explicit_arguments {
            if arguments.len() != enum_info.type_params.len() {
                let written = arguments.iter().map(|ty| self.diagnostic_type(ty)).collect::<Vec<_>>();
                let error = errors::explicit_type_arg_arity(
                    self.diagnostic_nominal_name(enum_name),
                    &enum_info.type_params,
                    &written,
                    span,
                );
                self.errors.push(error);
                return None;
            }
            arguments
        } else {
            if enum_info.type_params.is_empty() {
                return None;
            }
            let ResolvedType::Generic(expected_name, arguments) = expected_return_ty? else {
                return None;
            };
            if !self.source_type_names_same_declaration(expected_name, enum_name)
                || arguments.len() != enum_info.type_params.len()
                || arguments
                    .iter()
                    .any(|argument| !self.enum_construction_argument_is_fixed(argument))
            {
                return None;
            }
            arguments
        };
        // An alias shares its target's payload, and `variant_fields` is keyed by the canonical name only.
        let canonical_variant = enum_info
            .variant_aliases
            .get(method)
            .map(String::as_str)
            .unwrap_or(method);
        let substitutions = type_param_subst_map(&enum_info.type_params, arguments);
        let payloads = enum_info
            .variant_fields
            .get(canonical_variant)
            .map(|declared| {
                declared
                    .iter()
                    .map(|payload| substitute_resolved_type(payload, &substitutions))
                    .collect()
            })
            .unwrap_or_default();
        Some(EnumVariantInstantiation {
            arguments: arguments.clone(),
            payloads,
        })
    }

    /// Return whether a destination-provided enum argument is concrete in the current caller.
    ///
    /// A generic callee's provisional parameter remains an inference placeholder and must not select the enum's
    /// executable carrier. An active type parameter of the caller is already a real generic argument, including when
    /// nested inside another type, and is therefore preserved.
    fn enum_construction_argument_is_fixed(&self, argument: &ResolvedType) -> bool {
        if Self::is_settled_type_argument(argument) || self.active_type_param_name(argument).is_some() {
            return true;
        }
        match argument {
            ResolvedType::Generic(_, arguments) | ResolvedType::Tuple(arguments) => arguments
                .iter()
                .all(|argument| self.enum_construction_argument_is_fixed(argument)),
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner) => self.enum_construction_argument_is_fixed(inner),
            ResolvedType::FrozenDict(key, value) => {
                self.enum_construction_argument_is_fixed(key) && self.enum_construction_argument_is_fixed(value)
            }
            ResolvedType::Function(parameters, returned) => {
                parameters
                    .iter()
                    .all(|parameter| self.enum_construction_argument_is_fixed(&parameter.ty))
                    && self.enum_construction_argument_is_fixed(returned)
            }
            _ => false,
        }
    }

    /// Infer a generic enum variant's concrete owner from its checked payloads after argument checking.
    ///
    /// The pre-argument construction pass handles written receiver arguments and destination types because those
    /// facts must contextualize literals. With neither available, nonliteral payloads can still bind the enum's
    /// parameters from their own checked types. The construction is inferred only when the payloads fix every
    /// parameter; a parameter no payload fixes leaves the construction open, and no type is chosen for it.
    pub(super) fn inferred_enum_variant_construction(
        &mut self,
        base_ty: &ResolvedType,
        method: &str,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        span: Span,
    ) -> Option<EnumVariantInstantiation> {
        let ResolvedType::Named(enum_name) = base_ty else {
            return None;
        };
        let (type_params, declared_payloads, bindings) =
            self.enum_variant_payload_bindings(enum_name, method, args, arg_types)?;
        let arguments = type_params
            .iter()
            .map(|parameter| {
                bindings
                    .get(parameter)
                    .filter(|argument| self.enum_construction_argument_is_fixed(argument))
                    .cloned()
            })
            .collect::<Option<Vec<_>>>()?;
        self.refuse_unsatisfied_nominal_type_arguments(enum_name, &bindings, TypeArgumentOrigin::Inferred, &[], span);
        let payloads = declared_payloads
            .iter()
            .map(|payload| substitute_resolved_type(payload, &bindings))
            .collect();
        Some(EnumVariantInstantiation { arguments, payloads })
    }

    /// Bind a plain-named generic enum variant's parameters from its checked payloads.
    ///
    /// Returns the enum's type parameters, the variant's declared payloads and the bindings the payloads give, reading
    /// a nested constructor's exact inferred type first. `None` for `Option` and `Result`, which keep their
    /// constructor rules, for an enum without type parameters, and for payloads that do not match the variant.
    fn enum_variant_payload_bindings(
        &self,
        enum_name: &str,
        method: &str,
        args: &[CallArg],
        arg_types: &[ResolvedType],
    ) -> Option<(Vec<String>, Vec<ResolvedType>, HashMap<String, ResolvedType>)> {
        if matches!(
            collection_type_id(enum_name),
            Some(CollectionTypeId::Option | CollectionTypeId::Result)
        ) {
            return None;
        }
        let TypeInfo::Enum(info) = self.lookup_semantic_type_info(enum_name)? else {
            return None;
        };
        if info.type_params.is_empty() {
            return None;
        }
        let canonical_variant = info.variant_aliases.get(method).map(String::as_str).unwrap_or(method);
        let declared_payloads = info.variant_fields.get(canonical_variant)?.clone();
        if declared_payloads.len() != args.len() || declared_payloads.len() != arg_types.len() {
            return None;
        }

        let mut bindings = HashMap::new();
        for ((declared, actual), argument) in declared_payloads.iter().zip(arg_types).zip(args) {
            let expression = match argument {
                CallArg::Positional(expression)
                | CallArg::Named(_, expression)
                | CallArg::PositionalUnpack(expression)
                | CallArg::KeywordUnpack(expression) => expression,
            };
            let actual = self
                .type_info
                .calls
                .inferred_constructor_types
                .get(&expression.span)
                .or_else(|| self.type_info.calls.body_ir_constructor_types.get(&expression.span))
                .or_else(|| self.body_ir_checked_value_type(expression.span))
                .unwrap_or(actual);
            self.infer_type_param_bindings(declared, actual, &mut bindings);
        }
        Some((info.type_params.clone(), declared_payloads, bindings))
    }

    /// Refuse a plain-named generic enum variant construction whose payloads fix fewer than all of the enum's
    /// parameters, when neither a written type argument nor an expected type can fix the rest (#2762).
    ///
    /// An expected type that names the enum, such as a generic callee's `RecordState[T]` parameter, leaves the rest to
    /// that callee. A payload of an unknown type was reported where it was checked. Returns the construction's type
    /// arguments when it is refused, `Unknown` for each open one, so later uses of the value are not refused again.
    pub(super) fn refuse_open_enum_construction(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<Vec<ResolvedType>> {
        let ResolvedType::Named(enum_name) = base_ty else {
            return None;
        };
        if arg_types.iter().any(|ty| matches!(ty, ResolvedType::Unknown))
            || self.expected_type_names_declaration(call.expected_return_ty, enum_name)
        {
            return None;
        }
        let (type_params, _, bindings) =
            self.enum_variant_payload_bindings(enum_name, call.method, call.args, arg_types)?;
        let fixed = bindings
            .into_iter()
            .filter(|(_, argument)| self.enum_construction_argument_is_fixed(argument))
            .collect::<HashMap<_, _>>();
        let arguments = type_params
            .iter()
            .map(|type_param| fixed.get(type_param).cloned().unwrap_or(ResolvedType::Unknown))
            .collect();
        let owner = written_expression(&call.base.node).unwrap_or_else(|| enum_name.clone());
        let declaration = self
            .named_type_reference_identity(enum_name)
            .or_else(|| self.type_info.resolved_identity(call.base.span).cloned());
        self.refuse_undetermined_construction(OpenConstruction {
            owner: &owner,
            declaration,
            type_params: &type_params,
            fixed,
            written_rest: format!(".{}({})", call.method, written_arguments(call.args)),
            sources: "payload",
            span: call.span,
        });
        Some(arguments)
    }

    /// Type-check `receiver.method(...)` once the receiver, method name, explicit type arguments, and value arguments
    /// have been identified, against an optional type for the destination the result is being produced for.
    ///
    /// This is the shared arrival point for far more than ordinary user methods: C ABI constructors, `Result` and
    /// `Option` combinators, string and collection surfaces, iterator protocol methods, Rust-receiver calls resolved
    /// through inspected metadata, and `Enum.Variant(...)` construction all resolve here. Two consequences shape the
    /// body. The receiver type is established first, because nearly every later decision keys off it; and the
    /// arguments are checked exactly once, part-way through, so any contextual expectation an argument needs — a
    /// closure's parameter types, an enum variant's substituted payload — must be resolved before that point rather
    /// than corrected afterwards.
    ///
    /// `expected_return_ty` is the destination type, not the enclosing function's return type. Passing the immediate
    /// destination is what lets a construction be checked against the instantiation it is actually built for.
    pub(in crate::typechecker::check_expr) fn check_method_call_with_expected(
        &mut self,
        base: &Spanned<Expr>,
        method: &str,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        self.check_method_call_site(
            MethodCallSite {
                base,
                method,
                type_args,
                args,
                span,
                expected_return_ty,
            },
            None,
        )
    }

    /// Resolve a bracketed member on the same receiver path as an ordinary method. A stored or computed member
    /// supplies the base of an ordinary subscript instead of a method signature.
    pub(in crate::typechecker::check_expr) fn check_bracket_member_call(
        &mut self,
        base: &Spanned<Expr>,
        method: &str,
        subscript: &Spanned<Expr>,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let ResolvedCallSite {
            type_args,
            args,
            span,
            expected_return_ty,
            ..
        } = call;
        self.check_method_call_site(
            MethodCallSite {
                base,
                method,
                type_args,
                args,
                span,
                expected_return_ty,
            },
            Some(subscript),
        )
    }

    /// Check one member call, selecting an indexed value or the method once its receiver is checked.
    fn check_method_call_site(&mut self, call: MethodCallSite<'_>, subscript: Option<&Spanned<Expr>>) -> ResolvedType {
        let MethodCallSite {
            base,
            method,
            type_args,
            args,
            span,
            expected_return_ty,
        } = call;
        self.type_info.traits.inferred_method_identities.remove(&span);

        // ---- Receiver and declaration-selected forms ----
        if let Some(result) = self.check_compiler_known_method_call(&call) {
            if let Some(subscript) = subscript
                && type_args.is_empty()
            {
                self.errors
                    .push(errors::explicit_call_site_type_args_not_supported(subscript.span));
                return ResolvedType::Unknown;
            }
            return result;
        }
        if let Some(result) = self.check_module_call(
            base,
            method,
            ResolvedCallSite {
                callee_span: None,
                type_args,
                args,
                span,
                expected_return_ty,
            },
            subscript,
        ) {
            return result;
        }
        let (base_ty, receiver_surface) = self.check_method_receiver(&call);
        if let Some(subscript) = subscript {
            if receiver_surface == MemberBindingSurface::Instance
                && self.bracket_member_is_value(base, &base_ty, method)
            {
                let saved = self.prepared_bracket_receiver.replace((base.span, base_ty));
                let ty = self.check_indexed_call(
                    subscript,
                    ResolvedCallSite {
                        callee_span: Some(subscript.span),
                        type_args: &[],
                        args,
                        span,
                        expected_return_ty,
                    },
                );
                self.prepared_bracket_receiver = saved;
                return ty;
            }
            if type_args.is_empty() && !matches!(base_ty, ResolvedType::Unknown | ResolvedType::Never) {
                let nongeneric = self.declared_member_is_nongeneric(&base_ty, method);
                return self.refuse_expression_as_type_argument(
                    method,
                    nongeneric,
                    subscript.span,
                    ResolvedCallSite {
                        callee_span: None,
                        type_args,
                        args,
                        span,
                        expected_return_ty,
                    },
                );
            }
        }
        if let Err(error) = self.check_vocabulary_helper(base, method, args) {
            self.errors.push(error);
            return ResolvedType::Unknown;
        }
        let returned = self.check_method_on_receiver(&call, base_ty, receiver_surface);
        self.settle_terminal_result_receiver(&call, returned)
    }

    /// Close an intrinsic Result constructor consumed directly by unwrap or unwrap_or. The checked output and the
    /// default argument determine its success channel; an unspelled opposite side uses the existing constructor
    /// default. Other receivers and user-defined methods keep their independently checked types.
    fn settle_terminal_result_receiver(&mut self, call: &MethodCallSite<'_>, returned: ResolvedType) -> ResolvedType {
        let Some(BuiltinMethodId::Result(method @ (ResultMethodId::Unwrap | ResultMethodId::UnwrapOr))) =
            self.type_info.resolved_builtin_method_call(call.span)
        else {
            return returned;
        };
        if self.returned_result_constructor(call.base).is_none() {
            return returned;
        }
        let Some(mut receiver) = self.body_ir_checked_value_type(call.base.span).cloned() else {
            return returned;
        };
        let ResolvedType::Generic(name, parts) = &mut receiver else {
            return returned;
        };
        if collection_type_id(name) != Some(CollectionTypeId::Result) {
            return returned;
        }
        let [payload, _] = parts.as_mut_slice() else {
            return returned;
        };

        // ---- Context: the checked output and default describe the success slot ----
        super::super::fill_open_result_parts(payload, &returned, true);
        if method == ResultMethodId::UnwrapOr
            && let Some(CallArg::Positional(default) | CallArg::Named(_, default)) = call.args.first()
            && let Some(default_type) = self.body_ir_checked_value_type(default.span)
        {
            super::super::fill_open_result_parts(payload, default_type, true);
        }

        // ---- Carrier: settle an unwritten side, then publish its source descendants once ----
        let settled = self.settle_open_constructor_side(call.base, receiver);
        self.record_settled_branch_values(call.base, &settled);
        match settled.result_ok_type() {
            Some(payload) => self.body_ir_close_value_parts(&returned, payload),
            None => returned,
        }
    }

    /// Bind and validate arguments after bracket selection has established an ordinary method invocation.
    fn check_method_on_receiver(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: ResolvedType,
        receiver_surface: MemberBindingSurface,
    ) -> ResolvedType {
        let reached = builtin_receiver_through_borrow(&base_ty)
            .filter(|receiver| Self::compiler_builtin_method_identity(receiver, call.method).is_some());

        // If the receiver type is Unknown, be permissive and do not error on methods.
        if matches!(base_ty, ResolvedType::Unknown) {
            self.check_call_args(call.args);
            return ResolvedType::Unknown;
        }
        if let Some(never) = Self::never_after_operands([&base_ty]) {
            self.check_call_args(call.args);
            return never;
        }
        self.check_method_receiver_use(call, reached.unwrap_or(&base_ty));

        let registry_result = self.check_registry_method_call(call, &base_ty);
        if registry_result.is_none()
            && Self::is_borrowed_list_copy_call(call, &base_ty)
            && let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = base_ty
        {
            return *inner;
        }
        let base_ty = reached.unwrap_or(&base_ty);
        let result =
            registry_result.unwrap_or_else(|| self.resolve_method_on_receiver(call, base_ty, receiver_surface));
        self.check_receiver_change(call.base, base_ty, call.method, ReceiverUse::MethodCall, call.span);
        result
    }

    /// Resolve the selected receiver call and publish its native signature before recording its mutation effect.
    fn resolve_method_on_receiver(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        receiver_surface: MemberBindingSurface,
    ) -> ResolvedType {
        let MethodCallSite {
            method,
            type_args,
            args,
            span,
            ..
        } = *call;

        if receiver_surface == MemberBindingSurface::Instance && self.has_method_read_decoration(base_ty, method) {
            if let Some(ResolvedType::Function(params, result)) =
                self.check_bound_method_value(call.base, base_ty, method, span)
                && type_args.is_empty()
            {
                return self.check_function_value_call(
                    method,
                    &params,
                    &result,
                    None,
                    ResolvedCallSite {
                        callee_span: None,
                        type_args,
                        args,
                        span,
                        expected_return_ty: call.expected_return_ty,
                    },
                );
            }
            self.check_call_args(args);
            self.errors.push(crate::diagnostics::CompileError::type_error(
                format!("Decorated method '{method}' requires a bound receiver and ordinary arguments"),
                span,
            ));
            return ResolvedType::Unknown;
        }

        if let Some(result) = self.resolve_source_method_before_arguments(call, base_ty, receiver_surface) {
            return result;
        }

        if let Some(result) = self.resolve_generated_stored_method(call, base_ty, receiver_surface) {
            return result;
        }

        // ---- Arguments and native method resolution ----
        let argument_context = self.prepare_method_argument_context(call, base_ty);
        let arg_types = self.check_method_argument_types(call, base_ty, &argument_context);
        let MethodArgumentContext {
            rust_receiver_path,
            enum_variant_construction,
            enum_variant_parameters,
            rust_variant_construction,
            ..
        } = argument_context;

        if let Some(result) = self.check_receiver_protocol_call(call, base_ty, &arg_types) {
            return result;
        }

        if let Some(result) =
            self.check_native_method_receiver(call, &arg_types, rust_receiver_path, rust_variant_construction)
        {
            return result;
        }

        if let Some(ret) = self.check_numeric_helper_method(call, base_ty, &arg_types) {
            return ret;
        }
        // ---- Declared and builtin members ----
        if let Some(result) = self.check_trait_self_method_call(call, base_ty, &arg_types) {
            return result;
        }
        if let Some(result) = self.check_stored_shape_call(call, base_ty, receiver_surface) {
            return result;
        }
        if let Some(result) = self.check_nominal_reflection_method_call(call, base_ty) {
            return result;
        }
        if let Some(result) = self.check_enum_method_call(
            call,
            base_ty,
            &arg_types,
            enum_variant_construction,
            enum_variant_parameters,
        ) {
            return result;
        }

        if let Some(ret) = self.clone_builtin_value(base_ty, method, type_args, args, span) {
            return ret;
        }
        if let Some(result) = self.check_builtin_receiver_method_call(call, base_ty, &arg_types) {
            return result;
        }

        if let Some(ret) = self.check_reference_or_union_clone(call, base_ty, &arg_types) {
            return ret;
        }

        if let Some(result) = self.resolve_receiver_trait_method(call, base_ty, receiver_surface, &arg_types) {
            return result;
        }

        self.check_nominal_receiver_method(call, base_ty, receiver_surface, &arg_types)
    }

    /// Query source method parameters for an expression-only bracket operand that cannot enter type argument binding.
    fn declared_member_is_nongeneric(&self, receiver: &ResolvedType, method: &str) -> bool {
        let mut receiver = receiver;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = receiver {
            receiver = inner;
        }
        let (ResolvedType::Named(owner) | ResolvedType::Generic(owner, _)) = receiver else {
            return false;
        };
        let (methods, overloads) = match self.lookup_semantic_type_info(owner) {
            Some(TypeInfo::Class(info)) => (&info.methods, &info.method_overloads),
            Some(TypeInfo::Model(info)) => (&info.methods, &info.method_overloads),
            Some(TypeInfo::Newtype(info)) => (&info.methods, &info.method_overloads),
            Some(TypeInfo::Enum(info)) => (&info.methods, &info.method_overloads),
            _ => return false,
        };
        if let Some(candidates) = overloads.get(method) {
            candidates.iter().all(|candidate| candidate.type_params.is_empty())
        } else {
            methods
                .get(method)
                .is_some_and(|candidate| candidate.type_params.is_empty())
        }
    }

    /// Check a numeric resize method or an integer overflow helper on a numeric receiver.
    fn check_numeric_helper_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let MethodCallSite {
            method,
            type_args,
            args,
            span,
            expected_return_ty,
            ..
        } = *call;
        self.check_numeric_resize_method(base_ty, method, type_args, args, span, expected_return_ty)
            .or_else(|| self.check_integer_overflow_helper(base_ty, method, type_args, args, arg_types, span))
    }

    /// Check `clone` on a reference receiver, or a `Clone` trait method selected through a union receiver.
    fn check_reference_or_union_clone(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let MethodCallSite {
            method,
            type_args,
            args,
            span,
            ..
        } = *call;
        self.clone_reference_value(base_ty, method, type_args, args, span)
            .or_else(|| self.resolve_union_clone_trait_method_call(base_ty, method, type_args, args, arg_types, span))
    }
}

/// Reach a builtin collection, carrier or shared text or bytes receiver through its borrow (RFC 164).
/// Only an admitted Incan method uses the value's surface. Other names keep the native receiver for lookup.
fn builtin_receiver_through_borrow(base_ty: &ResolvedType) -> Option<&ResolvedType> {
    let (ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) = base_ty else {
        return None;
    };
    match inner.as_ref() {
        ResolvedType::Generic(name, _)
            if matches!(
                collection_type_id(name.as_str()),
                Some(
                    CollectionTypeId::List
                        | CollectionTypeId::Dict
                        | CollectionTypeId::Set
                        | CollectionTypeId::Option
                        | CollectionTypeId::Result
                )
            ) =>
        {
            Some(inner)
        }
        ResolvedType::Str | ResolvedType::FrozenStr | ResolvedType::Bytes
            if matches!(base_ty, ResolvedType::Ref(_)) =>
        {
            Some(inner)
        }
        _ => None,
    }
}
