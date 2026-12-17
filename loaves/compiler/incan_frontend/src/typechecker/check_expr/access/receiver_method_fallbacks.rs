//! Nominal and newtype receiver methods, method fallbacks, and receiver protocol calls.

use super::{
    CBindingEnumAccess, CallArg, CollectionTypeId, CompileError, Expr, MemberBindingSurface, MethodCallSite,
    NewtypeInfo, ResolvedType, ResultMethodId, RustFunctionSig, RustPathMethodCall, SourceMethodPrepass, Span, Spanned,
    TraitId, Type, TypeBoundInfo, TypeChecker, TypeInfo, collection_type_id, core_traits, enum_helpers, errors,
    magic_methods, result_methods, substitute_resolved_type, surface_accepts_unknown_methods, surface_types,
    trait_bounds,
};
use crate::ownership_metadata::{AccessMode, OwnershipContract, ResultDependency, SourceSlot, TypeComponent};
use crate::typechecker::check_expr::uncallable_values::callee_spelling;
use incan_lang::lang::stdlib::{self, diagnostics};
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::body_ir::{ERROR_MESSAGE_MEMBER, TraitImplementation, error_member_identity};

impl TypeChecker {
    /// Select compiler-provided common readers only for a checked authored error identity.
    pub(super) fn resolve_authored_error_member(
        &mut self,
        call: &MethodCallSite<'_>,
        receiver: &ResolvedType,
        surface: MemberBindingSurface,
    ) -> Option<ResolvedType> {
        if surface != MemberBindingSurface::Instance {
            return None;
        }
        let receiver = match receiver {
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => inner,
            receiver => receiver,
        };
        let authored_union = self.is_authored_error_union(receiver);
        let carrier = match call.method {
            ERROR_MESSAGE_MEMBER if authored_union => None,
            diagnostics::DIAGNOSTICS if authored_union || self.is_authored_error_case(receiver) => {
                Some(diagnostics::REPORT)
            }
            diagnostics::CAUSED_BY if authored_union || self.is_authored_error_case(receiver) => {
                Some(diagnostics::CAUSE_VIEW)
            }
            _ => return None,
        };
        self.check_call_args(call.args);
        if !call.args.is_empty() || !call.type_args.is_empty() {
            self.errors.push(CompileError::type_error(
                format!("Error.{} takes no arguments or type arguments", call.method),
                call.span,
            ));
            return Some(ResolvedType::Unknown);
        }
        let identity = error_member_identity(call.method);
        self.type_info.record_resolved_identity(call.span, identity.clone());
        let Some(carrier) = carrier else {
            self.record_selected_method_input_call(
                Some(&identity),
                Some(crate::ast::Receiver::Immutable),
                &[],
                None,
                call.span,
            );
            return Some(ResolvedType::Str);
        };
        let Some(result) = self.diagnostic_carrier(carrier) else {
            self.errors.push(CompileError::type_error(
                format!("Error.{} requires the standard diagnostics module", call.method),
                call.span,
            ));
            return Some(ResolvedType::Unknown);
        };
        self.type_info.declarations.ownership_contracts.insert(
            identity.clone(),
            OwnershipContract {
                schema_version: 1,
                modes: vec![AccessMode {
                    mode: OwnershipMode::Owned,
                    component: TypeComponent {
                        parameter: None,
                        children: Vec::new(),
                    },
                    underlying: result.clone(),
                }],
                result_source: Some(ResultDependency {
                    slot: SourceSlot::Receiver,
                    fields: Vec::new(),
                    aggregate: true,
                }),
            },
        );
        self.record_selected_method_input_call(
            Some(&identity),
            Some(crate::ast::Receiver::Immutable),
            &[],
            None,
            call.span,
        );
        Some(result)
    }

    /// Retain the standard declaration's owner without introducing a bare type binding into the caller.
    fn diagnostic_carrier(&mut self, name: &str) -> Option<ResolvedType> {
        let module = vec![stdlib::STDLIB_ROOT.to_owned(), stdlib::STDLIB_DIAGNOSTICS.to_owned()];
        let identity = self.loaf_member_identity(&module, name)?;
        let SymbolOrigin::Package { library, module_path } = &identity.origin else {
            return None;
        };
        if library != stdlib::STDLIB_PRIMITIVES_LOAF || module_path.as_slice() != [stdlib::STDLIB_DIAGNOSTICS] {
            return None;
        }
        let carrier = crate::typechecker::canonical_public_library_type_name(
            library,
            &format!("{}::{}", stdlib::STDLIB_DIAGNOSTICS, identity.declaration_name),
        );
        self.cache_transitive_pub_export_semantics(stdlib::STDLIB_PRIMITIVES_LOAF);
        self.type_info
            .declarations
            .body_ir_native_type_identities
            .insert(carrier.clone(), identity);
        Some(ResolvedType::Named(carrier))
    }

    /// Resolve the receiver's declared methods and carry the selected declaration into missing-method checking.
    ///
    /// Local bindings and imported layout keys reach the same semantic declaration lookup. An unresolved, open runtime
    /// surface remains permissive.
    pub(super) fn check_nominal_receiver_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        surface: MemberBindingSurface,
        arg_types: &[ResolvedType],
    ) -> ResolvedType {
        let name = match base_ty {
            ResolvedType::Generic(name, _) | ResolvedType::Named(name) => name,
            _ => return self.check_method_fallback(call, base_ty, arg_types, None),
        };
        let Some(info) = self.lookup_semantic_type_info(name).cloned() else {
            if matches!(base_ty, ResolvedType::Named(_))
                && surface_types::from_str(name).is_some_and(surface_accepts_unknown_methods)
            {
                return ResolvedType::Unknown;
            }
            return self.check_method_fallback(call, base_ty, arg_types, None);
        };
        self.resolve_declared_receiver_method(call, base_ty, name, &info, surface, arg_types)
            .unwrap_or_else(|| self.check_method_fallback(call, base_ty, arg_types, Some(&info)))
    }

    /// Select a member from the checked declaration, including newtype aliases and the generated enum message member.
    fn resolve_declared_receiver_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        name: &str,
        info: &TypeInfo,
        surface: MemberBindingSurface,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        if let TypeInfo::Newtype(newtype) = info {
            return self.resolve_nominal_newtype_method(call, base_ty, name, newtype, surface, arg_types);
        }
        if matches!(base_ty, ResolvedType::Named(_))
            && matches!(info, TypeInfo::Enum(_))
            && let Some(id @ enum_helpers::EnumHelperId::Message) = enum_helpers::from_str(call.method)
        {
            self.record_compiler_generated_member_identity(
                name,
                enum_helpers::as_str(id),
                Some(call.base.span),
                call.span,
            );
            return Some(ResolvedType::Str);
        }
        let (methods, overloads, adoptions) = match info {
            TypeInfo::Model(model) => (
                &model.methods,
                &model.method_overloads,
                self.trait_adoptions_for_type_methods(&model.trait_adoptions, &model.derives),
            ),
            TypeInfo::Class(class) => (
                &class.methods,
                &class.method_overloads,
                self.trait_adoptions_for_type_methods(&class.trait_adoptions, &class.derives),
            ),
            TypeInfo::Enum(enumeration) => (
                &enumeration.methods,
                &enumeration.method_overloads,
                self.trait_adoptions_for_type_methods(&enumeration.trait_adoptions, &enumeration.derives),
            ),
            _ => return None,
        };
        self.resolve_named_method(
            methods,
            Some(overloads),
            Some(&adoptions),
            call.method,
            surface,
            call.type_args,
            call.args,
            arg_types,
            call.span,
            base_ty,
            call.expected_return_ty,
        )
    }

    /// Resolve a newtype's declared method alias before considering its native backing type.
    ///
    /// A declared rusttype method may retain a native-to-source return coercion. Native backing lookup is a fallback
    /// only when no declared method was selected, and uses the same receiver expression and destination expectation.
    pub(super) fn resolve_nominal_newtype_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        owner: &str,
        newtype: &NewtypeInfo,
        surface: MemberBindingSurface,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let method = self.resolve_newtype_method_name(newtype, call.method);
        let adoptions = self.newtype_trait_adoptions_for_type_methods(owner, newtype);
        if let Some(result) = self.resolve_named_method(
            &newtype.methods,
            Some(&newtype.method_overloads),
            Some(&adoptions),
            method,
            surface,
            call.type_args,
            call.args,
            arg_types,
            call.span,
            base_ty,
            call.expected_return_ty,
        ) {
            if newtype.is_rusttype {
                self.retain_declared_rusttype_call(call.span);
                self.maybe_record_rusttype_return_coercion(newtype, method, &result, call.span);
            }
            return Some(result);
        }
        if newtype.is_rusttype
            && let ResolvedType::RustPath(path) = &newtype.underlying
        {
            return self.resolve_rust_path_method_call(RustPathMethodCall {
                rust_path: path,
                method,
                receiver_metadata: None,
                receiver_binding: None,
                receiver_expr: call.base,
                type_args: call.type_args,
                args: call.args,
                arg_types,
                receiver_span: call.base.span,
                expected_return_ty: call.expected_return_ty,
                span: call.span,
            });
        }
        None
    }

    /// Apply bound and missing-method rules using the declaration already consulted for this call.
    ///
    /// A magic method name is a method name like any other: a call of one that the receiver's type does not have is
    /// refused as a missing method (#3893).
    fn check_method_fallback(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
        declaration: Option<&TypeInfo>,
    ) -> ResolvedType {
        if let Some(result) = self.resolve_bound_placeholder_method(call, base_ty, arg_types) {
            return result;
        }
        if matches!(base_ty, ResolvedType::Generic(..)) && declaration.is_none() {
            return ResolvedType::Unknown;
        }
        if let Some(result) = self.check_unresolved_type_parameter_method(call, base_ty) {
            return result;
        }
        self.check_missing_method(call, base_ty, arg_types, declaration)
    }

    /// Resolve a generic placeholder's declared bound before permissive fallback can erase its result type.
    ///
    /// What a bound declares is available on every form of the receiver: the parameter itself and any shared or
    /// mutable borrow of it, however many borrows deep, reach the bound through one rule that looks through the
    /// borrows (#3892). The borrowed receiver is still the call's receiver, so access rules see the borrow.
    pub(super) fn resolve_bound_placeholder_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let mut receiver = base_ty;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = receiver {
            receiver = inner.as_ref();
        }
        if let Some(callable) = Self::argument_model_callable(receiver) {
            if let Some(incan_lang::lang::magic_methods::MagicMethodId::Fields) = magic_methods::from_str(call.method) {
                self.validate_reflection_magic_call(call.method, call.type_args, call.args, call.span);
                let concrete = self
                    .type_info
                    .declarations
                    .argument_model_layouts
                    .get(receiver)
                    .map(|layout| layout.canonical.clone());
                let owner = concrete.or_else(|| {
                    let binder = self.active_type_param_name(callable)?;
                    self.symbols.identity_of(self.symbols.lookup(binder)?).cloned()
                });
                if let Some(owner) = owner {
                    self.demand_argument_model_binder(callable);
                    let member =
                        owner.generated_member(call.method, incan_semantics_core::SemanticSourceTargetKind::Method);
                    self.type_info
                        .record_resolved_member_identity(call.span, member.clone(), owner.clone());
                    self.type_info.record_compiler_generated_member_identity(member, owner);
                }
                return Some(self.reflection_metadata_type());
            }
            if let Some(binder) = self.active_type_param_name(callable) {
                let model = crate::typechecker::signature_projections::argument_model_bound_key(binder);
                return Some(
                    self.resolve_generic_placeholder_method(
                        &model,
                        call.method,
                        call.type_args,
                        call.args,
                        arg_types,
                        call.span,
                        base_ty,
                        call.expected_return_ty,
                        false,
                    )
                    .unwrap_or_else(|| {
                        self.errors.push(crate::diagnostics::CompileError::type_error(
                            format!(
                                "ArgumentsOf has no checked '{}' member under its declared bounds",
                                call.method
                            ),
                            call.span,
                        ));
                        ResolvedType::Unknown
                    }),
                );
            }
        }
        if !self.is_generic_placeholder_type(receiver) {
            return None;
        }
        if let Some(result) = self.resolve_bound_rust_trait_method(call, receiver, arg_types) {
            return Some(result);
        }
        let name = self.generic_placeholder_name(receiver).map(str::to_string)?;
        self.resolve_generic_placeholder_method(
            &name,
            call.method,
            call.type_args,
            call.args,
            arg_types,
            call.span,
            base_ty,
            call.expected_return_ty,
            false,
        )
    }

    /// Retain generic reflection and inferred Clone facts while enforcing visible rigid type-parameter bounds.
    ///
    /// An invisible external bound remains open. A visible bound must declare non-Clone members; a placeholder outside
    /// an enclosing declaration keeps the existing permissive inferred result.
    pub(super) fn check_unresolved_type_parameter_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
    ) -> Option<ResolvedType> {
        if !self.is_generic_placeholder_type(base_ty) {
            return None;
        }
        if let Some(result) = self.generic_reflection_magic_method_return_type(call.method) {
            if let Some(id) = magic_methods::from_str(call.method) {
                self.record_compiler_generated_member_identity(
                    self.generic_placeholder_name(base_ty).unwrap_or_default(),
                    magic_methods::as_str(id),
                    Some(call.base.span),
                    call.span,
                );
            }
            self.validate_reflection_magic_call(call.method, call.type_args, call.args, call.span);
            return Some(result);
        }
        if let Some(parameter) = self.rigid_type_param_name(base_ty)
            && call.method != trait_bounds::rust::CLONE_METHOD
        {
            if self.active_type_param_bounds_are_visible(parameter)
                && !self.active_type_param_bound_declares_member(parameter, call.method)
            {
                self.errors.push(errors::type_parameter_method_not_declared(
                    parameter,
                    call.method,
                    call.span,
                ));
            }
            return Some(ResolvedType::Unknown);
        }
        self.record_body_ir_inferred_clone(base_ty, call.method, call.type_args, call.args, call.span);
        Some(base_ty.clone())
    }

    /// Resolve an unambiguous source method before arguments require a general contextual prepass.
    pub(super) fn resolve_source_method_before_arguments(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        surface: MemberBindingSurface,
    ) -> Option<ResolvedType> {
        let prepass = SourceMethodPrepass {
            method: call.method,
            receiver_surface: surface,
            type_args: call.type_args,
            args: call.args,
            span: call.span,
            receiver_ty: base_ty,
            expected_return_ty: call.expected_return_ty,
            shared_receiver: false,
        };
        let result = self.resolve_unambiguous_source_method_without_arg_prepass(&prepass)?;
        self.type_info
            .inherit_same_trait_method_module(call.base.span, call.span);
        Some(result)
    }

    /// Resolve a generated method against the primitive trait's actual checked signature.
    pub(super) fn resolve_generated_stored_method(
        &mut self,
        call: &MethodCallSite<'_>,
        receiver_ty: &ResolvedType,
        receiver_surface: MemberBindingSurface,
    ) -> Option<ResolvedType> {
        use incan_lang::lang::{magic_methods, stdlib};
        use magic_methods::MagicMethodId;

        let protocol = match (call.method, receiver_surface) {
            (stdlib::CRUMBLE_METHOD, MemberBindingSurface::Instance)
            | (stdlib::FROM_CRUMB_METHOD, MemberBindingSurface::Type) => stdlib::CRUMB_TRAIT,
            (method, surface) => match (magic_methods::from_str(method)?, surface) {
                (MagicMethodId::Walk, MemberBindingSurface::Instance) => stdlib::WALK_TRAIT,
                (MagicMethodId::Reconstruct, MemberBindingSurface::Type) => stdlib::RECONSTRUCT_TRAIT,
                _ => return None,
            },
        };
        let (receiver, shared_receiver) = match receiver_ty {
            ResolvedType::Ref(inner) => (inner.as_ref(), true),
            ResolvedType::RefMut(inner) => (inner.as_ref(), false),
            _ => (receiver_ty, false),
        };
        let owner = self.generated_stored_owner(receiver, protocol)?;
        let adoption = Self::generated_stored_bound(protocol);
        let prepass = SourceMethodPrepass {
            method: call.method,
            receiver_surface,
            type_args: call.type_args,
            args: call.args,
            span: call.span,
            receiver_ty: receiver,
            expected_return_ty: call.expected_return_ty,
            shared_receiver,
        };
        let errors_before = self.errors.len();
        let result = self.resolve_unambiguous_adopted_trait_method_without_arg_prepass(&[adoption], &prepass)?;
        if protocol == stdlib::CRUMB_TRAIT && self.errors.len() == errors_before {
            self.retain_generated_crumb_default(owner, call.span);
        }
        Some(result)
    }

    /// Resolve a checked closed argument model's static JSON decoder through the standard trait's signature.
    pub(super) fn resolve_closed_argument_decoder(
        &mut self,
        call: &MethodCallSite<'_>,
        receiver: &ResolvedType,
        surface: MemberBindingSurface,
    ) -> Option<ResolvedType> {
        let protocol = stdlib::StdlibJsonTraitId::Deserialize;
        if surface != MemberBindingSurface::Type
            || !stdlib::stdlib_json_trait_method_names(protocol).contains(&call.method)
        {
            return None;
        }
        Self::argument_model_callable(receiver)?;
        let name = crate::typechecker::json_member_requirements::protocol_name(protocol);
        let module = [stdlib::STDLIB_ROOT, stdlib::STDLIB_SERDE, stdlib::STDLIB_JSON].map(str::to_owned);
        self.loaf_member_identity(&module, name)?;
        if !self.retain_closed_argument_decoder(receiver, call.span)? {
            return Some(ResolvedType::Unknown);
        }
        let adoption = TypeBoundInfo {
            name: name.into(),
            source_name: Some(name.into()),
            type_args: Vec::new(),
            module_path: Some(module.to_vec()),
            implementation_type_params: Vec::new(),
            inferred: false,
        };
        let prepass = SourceMethodPrepass {
            method: call.method,
            receiver_surface: surface,
            type_args: call.type_args,
            args: call.args,
            span: call.span,
            receiver_ty: receiver,
            expected_return_ty: call.expected_return_ty,
            shared_receiver: false,
        };
        self.resolve_unambiguous_adopted_trait_method_without_arg_prepass(&[adoption], &prepass)
    }

    /// Retain the checked adoption of this exact default so the ordinary trait lowering can instantiate its body.
    /// Only an accepted automatic Crumb call reaches this path, and the same owner needs each slot at most once.
    fn retain_generated_crumb_default(&mut self, receiver: &str, span: Span) {
        let Some(owner) = self.type_info.checked_nominal_identity(receiver).cloned() else {
            return;
        };
        let Some(method) = self.type_info.resolved_identity(span).cloned() else {
            return;
        };
        let implementation = TraitImplementation {
            owner,
            implementation: method.clone(),
            method,
            slot_arguments: Vec::new(),
            type_arguments: Vec::new(),
        };
        let retained = &mut self.type_info.declarations.checked_standard_implementations;
        if !retained.contains(&implementation) {
            retained.push(implementation);
        }
    }

    /// Apply established builtin receiver policies in order after native, trait-Self and enum dispatch declined.
    pub(super) fn check_builtin_receiver_method_call(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        if let Some(result) = self.runtime_primitive_method_return(base_ty, call.method) {
            return Some(result);
        }
        if let Some(result) = self.check_text_method_call(call, base_ty, arg_types) {
            return Some(result);
        }
        self.check_builtin_collection_method_args(base_ty, call.method, call.args, call.span);
        if let Some(result) = self.check_frozen_collection_method_call(call, base_ty, arg_types) {
            return Some(result);
        }
        if let Some(result) = self.check_option_method_call(call, base_ty, arg_types) {
            return Some(result);
        }
        if let Some(result) = self.check_result_unwrap_method_call(call, base_ty, arg_types) {
            return Some(result);
        }
        if let ResolvedType::Generic(name, arguments) = base_ty
            && collection_type_id(name.as_str()) == Some(CollectionTypeId::Result)
            && arguments.len() == 2
            && Self::result_combinator_name(call.method)
        {
            let first_error = self.errors.len();
            let result = self.check_result_combinator_method(
                arguments[0].clone(),
                arguments[1].clone(),
                call.method,
                call.args,
                arg_types,
                call.span,
            );
            if self.errors.len() == first_error
                && result_methods::from_str(call.method) == Some(ResultMethodId::MapErr)
                && let Some(callback) = arg_types.first()
            {
                self.record_selected_result_map_err_input_call(callback, &result, call.span);
            }
            return Some(result);
        }
        self.check_generic_collection_method_call(call, base_ty, arg_types)
    }

    /// Resolve checked trait receivers before nominal lookup, retaining module context for a selected trait member.
    pub(super) fn resolve_receiver_trait_method(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        surface: MemberBindingSurface,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let trait_name = match base_ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => Some(name.as_str()),
            _ => None,
        };
        if trait_name.is_some_and(|name| self.lookup_semantic_trait_info(name).is_some()) {
            if let Some(result) = self.resolve_trait_receiver_method(
                base_ty,
                call.method,
                surface,
                call.type_args,
                call.args,
                arg_types,
                call.span,
                call.expected_return_ty,
            ) {
                self.type_info
                    .inherit_same_trait_method_module(call.base.span, call.span);
                return Some(result);
            }
            self.errors.push(errors::missing_method(
                &self.diagnostic_type(base_ty),
                call.method,
                call.span,
            ));
            return Some(ResolvedType::Unknown);
        }
        self.resolve_unbound_trait_receiver_method(
            call.base.span,
            base_ty,
            call.method,
            surface,
            call.type_args,
            call.args,
            arg_types,
            call.span,
            call.expected_return_ty,
        )
    }

    /// Validate receiver mutation and retain the checked binding and builtin member facts before method selection.
    pub(super) fn check_method_receiver_use(&mut self, call: &MethodCallSite<'_>, base_ty: &ResolvedType) {
        self.reject_mutating_call_through_immutable_self(call.base, base_ty, call.method, call.span);
        self.refuse_mutating_call_through_read_only_binding(call.base, base_ty, call.method, call.span);
        self.record_mutable_receiver_method_call(base_ty, call.method, call.span);
        if let Some(selection) = Self::compiler_builtin_method_selection(base_ty, call.method) {
            self.note_lazy_result_member(selection.operation);
            self.type_info.record_resolved_identity(call.span, selection.identity);
            if let Some(operation) = selection.operation {
                self.type_info.record_resolved_builtin_method_call(call.span, operation);
            }
        }
    }

    /// Identify the existing `to_vec()` source contract on a borrowed list without copying its resolved type.
    pub(super) fn is_borrowed_list_copy_call(call: &MethodCallSite<'_>, base_ty: &ResolvedType) -> bool {
        call.method == "to_vec"
            && call.args.is_empty()
            && matches!(base_ty, ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)
                if matches!(inner.as_ref(), ResolvedType::Generic(name, _)
                    if collection_type_id(name.as_str()) == Some(CollectionTypeId::List)))
    }

    /// Reject property invocation and resolve list/iterator protocols before native method lookup.
    pub(super) fn check_receiver_protocol_call(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        if self.receiver_has_computed_property(base_ty, call.method, call.span) {
            self.errors
                .push(errors::property_called_as_method(call.method, call.span));
            return Some(ResolvedType::Unknown);
        }
        if let Some(result) =
            self.resolve_list_method_by_argument_count(base_ty, call.method, call.args, arg_types, call.span)
        {
            return Some(result);
        }
        let result =
            self.resolve_iterator_protocol_method_call(base_ty, call.method, call.args, arg_types, call.span)?;
        if self.iterator_protocol_element_type(base_ty).is_some() {
            self.mark_direct_iterator_binding_consumed(call.base, call.method, call.span);
        }
        Some(result)
    }

    /// Resolve `Binding.Enum.Variant` through the checked binding descriptor.
    ///
    /// Binding enums are data-shaped class members, not source enum declarations. This records the selected variant so
    /// target verification can supply its folded numeric value before lowering emits an ordinary Incan integer literal.
    pub(super) fn check_c_binding_enum_constant(
        &mut self,
        base: &Spanned<Expr>,
        field: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        let Expr::Field(binding_expr, enumeration) = &base.node else {
            return None;
        };
        let Expr::Ident(binding) = &binding_expr.node else {
            return None;
        };
        let descriptor = self.type_info.c_abi.bindings.get(binding)?;
        let declaration = descriptor
            .enums
            .iter()
            .find(|candidate| candidate.name == *enumeration)?;
        if !declaration.variants.iter().any(|variant| variant.name == field) {
            self.errors.push(CompileError::type_error(
                format!("C binding enum `{binding}.{enumeration}` does not declare `{field}`"),
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        self.type_info.c_abi.enum_accesses.push(CBindingEnumAccess {
            span,
            binding: binding.clone(),
            enumeration: enumeration.clone(),
            variant: field.to_string(),
        });
        Some(ResolvedType::Int)
    }

    /// Resolve methods supplied by Clone for anonymous union wrappers.
    pub(super) fn resolve_union_clone_trait_method_call(
        &mut self,
        receiver_ty: &ResolvedType,
        method: &str,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        arg_types: &[ResolvedType],
        span: Span,
    ) -> Option<ResolvedType> {
        if !receiver_ty.is_union() {
            return None;
        }

        let adoption = TypeBoundInfo {
            name: core_traits::as_str(TraitId::Clone).to_string(),
            source_name: None,
            type_args: Vec::new(),
            module_path: None,
            implementation_type_params: Vec::new(),
            inferred: false,
        };
        let entry = self.trait_method_entry_resolved_for_adoption(&adoption, method, span)?;
        if !self.is_clone_type(receiver_ty) {
            self.errors.push(CompileError::type_error(
                format!(
                    "Union type '{}' cannot use '{method}(...)' because not all variants are cloneable",
                    self.diagnostic_type(receiver_ty)
                ),
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        Some(self.check_resolved_generic_method_call(
            method,
            entry.info,
            type_args,
            args,
            arg_types,
            span,
            receiver_ty,
            Some(&entry.origin_trait),
            None,
        ))
    }

    /// Return the owner type parameters an associated function's result carries that neither its arguments nor a
    /// declared default can fix, in declaration order; empty when the call is not open.
    ///
    /// `HashMap::new() -> HashMap<K, V, RandomState>` leaves `K` and `V` to the caller's context, while the hasher
    /// parameter has a declared default and is never open; `from_iter(iter: I) where I: IntoIterator<Item = (K,
    /// V)>` names them in a parameter, so the argument fixes them and nothing is open. A result written as `Self`
    /// stands for the owner with every parameter. The displays are compared token by token so a parameter named
    /// `K` does not match inside `Key`.
    pub(in crate::typechecker) fn open_rust_owner_type_args(
        sig: &RustFunctionSig,
        type_info: &incan_lang::interop::RustTypeInfo,
    ) -> Vec<String> {
        let mentions = |display: &str, param: &str| {
            display
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .any(|token| token == param)
        };
        let result_is_self = mentions(sig.return_type.as_str(), "Self");
        let open = type_info
            .type_params
            .iter()
            .enumerate()
            .filter(|(index, param)| {
                let has_default = type_info
                    .type_param_defaults
                    .get(*index)
                    .is_some_and(|default| default.is_some());
                !has_default && (result_is_self || mentions(sig.return_type.as_str(), param))
            })
            .map(|(_, param)| param.clone())
            .collect::<Vec<_>>();
        if open.iter().any(|param| {
            sig.params
                .iter()
                .any(|argument| mentions(argument.type_display.as_str(), param))
        }) {
            return Vec::new();
        }
        open
    }
}

impl TypeChecker {
    /// Resolve a field call as a call of the checked field value. A function signature uses the held-value binder.
    /// A generic or nominal callable uses the same invocation hook and receiver access as a parenthesized field.
    pub(super) fn check_stored_callable_call(
        &mut self,
        call: &MethodCallSite<'_>,
        base_ty: &ResolvedType,
        arg_types: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let owner = match base_ty {
            ResolvedType::SelfType => self.current_method_owner_type()?,
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => (**inner).clone(),
            other => other.clone(),
        };
        let (type_name, type_args) = match &owner {
            ResolvedType::Named(name) => (name.clone(), Vec::new()),
            ResolvedType::Generic(name, args) => (name.clone(), args.clone()),
            _ => return None,
        };
        let stored = match self.lookup_semantic_type_info(&type_name) {
            Some(TypeInfo::Model(model)) => model.fields.get(call.method).map(|field| field.ty.clone()),
            Some(TypeInfo::Class(class)) => class.fields.get(call.method).map(|field| field.ty.clone()),
            _ => None,
        }?;
        if !matches!(stored, ResolvedType::Function(..))
            && stored.stored_callable_signature().is_none()
            && !self.is_user_operator_receiver(&stored)
        {
            // A field whose type cannot be called is refused as a call of that field (#3847).
            let field = callee_spelling(&call.base.node).map(|base| format!("{base}.{}", call.method));
            return self
                .refuse_uncallable_value(field.as_deref(), &stored, call.span)
                .then_some(ResolvedType::Unknown);
        }
        if !call.type_args.is_empty() {
            return None;
        }
        let stored = self.resolve_nominal_field_type(&type_name, Some(&type_args), call.method, call.span)?;
        let signature = stored.stored_callable_signature().unwrap_or(&stored);
        let ResolvedType::Function(params, result) = signature else {
            if self.is_user_operator_receiver(&stored) {
                let field = self.type_info.references.resolved_identities.remove(&call.span)?;
                self.type_info.references.stable_declaration_contexts.remove(&call.span);
                let receiver = Spanned::new(
                    Expr::Field(Box::new(call.base.clone()), call.method.to_owned()),
                    call.span,
                );
                let first_error = self.errors.len();
                let result = self.resolve_call_dunder(&receiver, &stored, call.args, arg_types, call.span);
                if self.errors.len() == first_error {
                    self.type_info
                        .calls
                        .body_ir_stored_callable_fields
                        .insert(call.span, field);
                    self.retain_callable_bound_input_call(&receiver, call.span);
                }
                return Some(result.unwrap_or(ResolvedType::Unknown));
            }
            return None;
        };
        let mut type_bindings = std::collections::HashMap::new();
        let value_params = self.function_value_parameters(params);
        let first_error = self.errors.len();
        self.validate_callable_arg_bindings(
            "<callable>",
            &value_params,
            call.args,
            arg_types,
            &mut type_bindings,
            call.span,
        );
        let final_params = Self::substitute_callable_params(params, &type_bindings);
        if self.errors.len() == first_error {
            let storage = (
                stored.stored_callable_signature().is_some(),
                stored.stored_callable_requires_mut(),
            );
            self.record_stored_field_call(call.base, call.span, call.span, Some(storage));
        }
        if self.errors.len() == first_error
            && final_params
                .iter()
                .any(|slot| self.function_input_mode(&slot.ty).is_some())
        {
            self.record_indirect_input_call(None, call.span, &final_params, call.span);
        }
        self.type_info
            .record_call_site_callable_params_for_dispatch(call.span, &final_params);
        Some(substitute_resolved_type(result, &type_bindings))
    }
}

#[cfg(test)]
#[path = "receiver_method_fallbacks_tests.rs"]
mod tests;
