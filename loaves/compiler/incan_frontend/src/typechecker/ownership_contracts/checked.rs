//! Resolve explicit declarations into canonical slots and stored-field identities before refusing execution.

use super::TypeChecker;
use crate::ast::{Declaration, FunctionDecl, MethodDecl, Param, Program, Receiver, ResultSource, Span, Spanned, Type};
use crate::diagnostics::CompileError;
use crate::ownership_metadata::{
    AccessMode, CheckedOwnershipContract, OwnershipContract, ResultDependency, SourceSlot, TypeComponent,
};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::{CallableParam, MethodInfo, ResolvedType, TypeInfo};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::clone_methods::CloneMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_lang::lang::types::ownership;
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind, SymbolOrigin};
use std::collections::{BTreeMap, HashMap, HashSet};

mod result_headers;

struct Signature<'a> {
    parameters: &'a [Spanned<Param>],
    parameter_types: &'a [ResolvedType],
    result: &'a Spanned<Type>,
    result_type: &'a ResolvedType,
    source: Option<&'a Spanned<ResultSource>>,
    receiver: Option<(&'a str, &'a ResolvedType)>,
    receiver_mode: Option<Receiver>,
}

impl TypeChecker {
    /// Retain one compiler-selected builtin `Clone.clone` invocation after its receiver and zero-argument surface
    /// have checked. Compiler-owned Clone members have no source declaration, so this exact fact lets source flow
    /// reuse the normal invocation path without treating a same-spelled user method as a copy operation.
    pub(in crate::typechecker) fn record_selected_clone_input_call(&mut self, span: Span) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let callee = crate::symbols::canonical_builtin_member_identity(
            incan_lang::lang::traits::as_str(incan_lang::lang::traits::TraitId::Clone),
            incan_lang::lang::trait_bounds::rust::CLONE_METHOD,
        );
        let selected_identity = self.type_info.resolved_identity(span) == Some(&callee)
            || self.type_info.traits.inferred_method_identities.get(&span) == Some(&callee);
        if !selected_identity
            || self.type_info.resolved_builtin_method_call(span) != Some(BuiltinMethodId::Clone(CloneMethodId::Clone))
        {
            return;
        }
        self.type_info.record_call_site_callable_params_exact(span, &[]);
        self.type_info.protocols.explicit_input_calls.insert(
            span,
            super::InputCall {
                site: span,
                kind: super::InputCallKind::Ordinary,
                prospective_only: false,
                owner: Some(owner),
                callee,
                parameters: Vec::new(),
                receiver: Some(Receiver::Immutable),
                generic_result_source: None,
            },
        );
    }

    /// Retain the compiler-selected `Result.map_err` call only after its callback and result have both checked.
    /// This is the builtin combinator's exact selected surface, not a fallback for arbitrary builtin methods.
    pub(in crate::typechecker) fn record_selected_result_map_err_input_call(
        &mut self,
        callback: &ResolvedType,
        result: &ResolvedType,
        span: Span,
    ) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let Some(callee) = self.type_info.resolved_identity(span).cloned() else {
            return;
        };
        let callback_is_checked = matches!(callback, ResolvedType::Function(parameters, _) if parameters.len() == 1);
        let result_is_checked = matches!(result, ResolvedType::Generic(name, sides)
            if crate::typechecker::helpers::collection_type_id(name)
                == Some(incan_lang::lang::types::collections::CollectionTypeId::Result)
                && sides.len() == 2);
        if callee != crate::symbols::canonical_builtin_member_identity("Result", "map_err")
            || self.type_info.resolved_builtin_method_call(span)
                != Some(BuiltinMethodId::Result(ResultMethodId::MapErr))
            || !callback_is_checked
            || !result_is_checked
        {
            return;
        }
        let parameters = vec![CallableParam::positional(callback.clone())];
        self.type_info.record_call_site_callable_params_exact(span, &parameters);
        self.type_info.protocols.explicit_input_calls.insert(
            span,
            super::InputCall {
                site: span,
                kind: super::InputCallKind::Ordinary,
                prospective_only: false,
                owner: Some(owner),
                callee,
                parameters,
                receiver: Some(Receiver::Immutable),
                generic_result_source: None,
            },
        );
    }

    /// Retain successful selected calls in the isolated body writer. Ordinary candidates survive while the
    /// completed body needs executable input analysis or prospective place checking. Candidate speculation is
    /// discarded with its normal call artifacts, and every caller still owes a selected explicit contract.
    pub(in crate::typechecker) fn record_explicit_input_call(
        &mut self,
        identity: Option<&CanonicalSymbolId>,
        parameters: &[CallableParam],
        receiver: Option<Receiver>,
        generic_result_source: Option<SourceSlot>,
        span: Span,
    ) {
        self.type_info.record_call_site_callable_params_exact(span, parameters);
        if let Some(call) = self.explicit_input_call_fact(identity, parameters, receiver, generic_result_source, span) {
            self.type_info.protocols.explicit_input_calls.insert(span, call);
        }
    }

    /// Retain a method only after dispatch selected it, using the completed parameter inventory. Diagnostic fallback
    /// validation can inspect a candidate but must not publish it as the source call's ownership target. Explicit and
    /// ordinary methods use the same selected identity; the latter retain their fixed inferred receiver contract.
    pub(in crate::typechecker) fn record_selected_method_input_call(
        &mut self,
        identity: Option<&CanonicalSymbolId>,
        receiver: Option<Receiver>,
        declared: &[CallableParam],
        generic_result_source: Option<SourceSlot>,
        span: Span,
    ) {
        let parameters = self
            .type_info
            .call_site_callable_params(span)
            .unwrap_or(declared)
            .to_vec();
        self.type_info.record_call_site_callable_params_exact(span, &parameters);
        let call = self.explicit_input_call_fact(identity, &parameters, receiver, generic_result_source, span);
        if let Some(call) = call {
            self.type_info.protocols.explicit_input_calls.insert(span, call);
        }
    }

    /// Retain a selected generated or builtin zero-argument member's receiver for prospective graph analysis.
    pub(in crate::typechecker) fn record_prospective_receiver_input_call(&mut self, span: Span, access: Receiver) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let Some(callee) = self.type_info.resolved_identity(span).cloned() else {
            return;
        };
        self.type_info.protocols.explicit_input_calls.insert(
            span,
            super::InputCall {
                site: span,
                kind: super::InputCallKind::Ordinary,
                prospective_only: true,
                owner: Some(owner),
                callee,
                parameters: Vec::new(),
                receiver: Some(access),
                generic_result_source: None,
            },
        );
    }

    /// Retain a successful call through a callable parameter or an explicitly typed held value. Ordinary local
    /// closures keep the existing capture-aware route.
    pub(in crate::typechecker) fn record_indirect_input_call(
        &mut self,
        expression: Option<&Spanned<crate::ast::Expr>>,
        callee_span: Span,
        parameters: &[CallableParam],
        span: Span,
    ) {
        let Some(owner) = self.current_body_identity().cloned() else {
            return;
        };
        let explicit = self.note_held_function_input_modes(parameters);
        let callee = expression
            .and_then(|value| self.held_function_source(value))
            .or_else(|| self.type_info.resolved_identity(callee_span));
        let Some(callee) = callee.cloned() else {
            return;
        };
        if !matches!(
            callee.kind,
            SemanticSourceTargetKind::Parameter
                | SemanticSourceTargetKind::Local
                | SemanticSourceTargetKind::Field
                | SemanticSourceTargetKind::Static
        ) {
            return;
        }
        self.type_info.protocols.explicit_input_calls.insert(
            span,
            super::InputCall {
                site: span,
                kind: super::InputCallKind::Indirect,
                prospective_only: callee.kind != SemanticSourceTargetKind::Parameter && !explicit,
                owner: Some(owner),
                callee,
                parameters: parameters.to_vec(),
                receiver: None,
                generic_result_source: None,
            },
        );
    }

    /// Capture successful selection once. Plain calls stay provisional until the isolated body writer has
    /// independently established an explicit obligation. Canonical ordinary functions and methods retain their
    /// selected fixed header; noncanonical and incomplete headers stay staged.
    fn explicit_input_call_fact(
        &self,
        identity: Option<&CanonicalSymbolId>,
        parameters: &[CallableParam],
        receiver: Option<Receiver>,
        generic_result_source: Option<SourceSlot>,
        site: Span,
    ) -> Option<super::InputCall> {
        let callee = identity?;
        let kind = if self
            .type_info
            .declarations
            .ownership_contracts
            .get(callee)
            .is_some_and(|contract| {
                contract.result_source.is_some()
                    || crate::ownership_metadata::owned_result(Some(contract)).is_ok_and(|result| result.is_some())
                    || contract.modes.iter().any(|mode| mode.component.parameter.is_some())
            }) {
            super::InputCallKind::Explicit
        } else {
            self.current_body_identity()?;
            super::InputCallKind::Ordinary
        };
        let mut call = super::InputCall {
            site,
            kind,
            prospective_only: false,
            owner: self.current_body_identity().cloned(),
            callee: callee.clone(),
            parameters: parameters.to_vec(),
            receiver,
            generic_result_source: generic_result_source.filter(|_| {
                self.type_info
                    .declarations
                    .ownership_contracts
                    .get(callee)
                    .is_none_or(|contract| contract.result_source.is_none())
            }),
        };
        if self.type_info.selected_input_contract(&call).is_err() {
            self.type_info.selected_prospective_input_contract(&call).ok()?;
            call.prospective_only = true;
        }
        Some(call)
    }

    /// Select a source from the callee's open signature, using only the already checked type substitution.
    /// Equal concrete argument types never identify a source. The same declared binder must occur in the result
    /// and in exactly one input, with every borrowed result binder supplied by that input.
    pub(in crate::typechecker) fn generic_result_source(
        &self,
        result: &ResolvedType,
        parameters: &[CallableParam],
        receiver_binders: &[String],
        bindings: &HashMap<String, ResolvedType>,
    ) -> Option<SourceSlot> {
        let borrowed: Vec<_> = bindings
            .iter()
            .filter(|(_, argument)| self.type_holds_borrow(argument))
            .map(|(binder, _)| binder.clone())
            .collect();
        if borrowed.is_empty() || self.type_holds_borrow(result) {
            return None;
        }
        let mut returned = Vec::new();
        Self::collect_named_type_params(result, &borrowed, &mut returned);
        if returned.is_empty() {
            return None;
        }
        let mut source = None;
        if returned.iter().any(|binder| receiver_binders.contains(binder)) {
            if !returned.iter().all(|binder| receiver_binders.contains(binder)) {
                return None;
            }
            source = Some(SourceSlot::Receiver);
        }
        for (slot, parameter) in parameters.iter().enumerate() {
            let mut input = Vec::new();
            Self::collect_named_type_params(&parameter.ty, &returned, &mut input);
            if input.is_empty() {
                continue;
            }
            if source.is_some() || input.len() != returned.len() {
                return None;
            }
            source = Some(SourceSlot::Parameter(slot));
        }
        source
    }

    /// Project only the direct input modes owned by the selected declaration into call-local value types.
    /// Published parameter metadata remains unchanged, and the canonical contract stays available for access
    /// checking. Wrapper shape disagreement is refused instead of guessing from a type's display spelling.
    pub(in crate::typechecker) fn ownership_call_value_parameters(
        &self,
        identity: Option<&CanonicalSymbolId>,
        parameters: &[CallableParam],
        receiver: Option<&ResolvedType>,
        span: Span,
    ) -> Result<Option<Vec<CallableParam>>, CompileError> {
        let Some(contract) =
            identity.and_then(|identity| self.type_info.declarations.ownership_contracts.get(identity))
        else {
            return Ok(None);
        };
        // Method parameter checking has already closed Self against this selected receiver. Apply exactly the
        // same substitution to its ownership payload; Self is never an unconstrained wildcard in validation.
        let receiver_contract = receiver.map(|receiver| {
            let mut projected = contract.clone();
            for mode in &mut projected.modes {
                mode.underlying = self.substitute_self_in_resolved_type(mode.underlying.clone(), receiver);
            }
            projected
        });
        let contract = receiver_contract.as_ref().unwrap_or(contract);
        let imported = identity.is_some_and(|identity| !self.declared_in_current_module(identity));
        let mut output = None;
        for mode in &contract.modes {
            let Some(slot) = mode.component.parameter else {
                continue;
            };
            if !mode.component.children.is_empty() || mode.mode == ownership::OwnershipMode::Reference {
                continue;
            }
            let parameter = parameters.get(slot).ok_or_else(|| {
                CompileError::type_error(
                    "Selected ownership parameter slot is outside the signature".into(),
                    span,
                )
                .with_stable_code("INCAN-T0123")
            })?;
            // An imported contract's payload is spelled in its declaring module, while the caller sees the parameter
            // re-spelled for its own scope, for example a nominal it does not import by its carrier key. The same
            // mode on the parameter's own wrapper selects that slot; the caller's spelling is the value type.
            let respelled = imported
                && matches!(&parameter.ty, ResolvedType::Generic(name, arguments)
                    if arguments.len() == 1 && self.explicit_ownership_mode(name) == Some(mode.mode));
            let underlying = crate::ownership_metadata::input_value_type_matching(
                Some(contract),
                slot,
                &parameter.ty,
                &|declared, instantiated| {
                    respelled
                        || (self.types_compatible(declared, instantiated)
                            && self.types_compatible(instantiated, declared))
                },
            )
            .map_err(|reason| CompileError::type_error(reason.into(), span).with_stable_code("INCAN-T0123"))?;
            let projected = output.get_or_insert_with(|| parameters.to_vec());
            projected[slot].ty = underlying.clone();
        }
        Ok(output)
    }

    /// Separate a direct input obligation from the value seen by its body. Canonical alias provenance is retained;
    /// a user type with the same spelling is not stripped. Nested and returned access contracts stay staged.
    pub(in crate::typechecker) fn explicit_input_contract(
        &self,
        annotation: &Type,
        ty: &ResolvedType,
    ) -> Option<AccessMode<ResolvedType>> {
        self.explicit_root_contract(annotation, ty)
            .filter(|mode| mode.mode != ownership::OwnershipMode::Reference)
    }

    /// Capture a canonical outer access request before a binding changes lookup. Callers decide which authoring
    /// roles their current stage supports; an unsupported mode is still a fact and cannot be silently erased.
    pub(in crate::typechecker) fn explicit_root_contract(
        &self,
        annotation: &Type,
        ty: &ResolvedType,
    ) -> Option<AccessMode<ResolvedType>> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        let [underlying] = arguments.as_slice() else {
            return None;
        };
        let mut aliases = BTreeMap::new();
        self.ownership_alias_identities(annotation, &mut aliases);
        let mode = match aliases.get(name) {
            Some(identity) if identity.origin == SymbolOrigin::Builtin => {
                ownership::from_str(&identity.declaration_name)
            }
            Some(_) => None,
            None => self.explicit_ownership_mode(name),
        };
        let mode = mode?;
        Some(AccessMode {
            mode,
            component: TypeComponent {
                parameter: Some(0),
                children: Vec::new(),
            },
            underlying: underlying.clone(),
        })
    }

    /// Read an exact declaration slot instead of looking up an annotation name again in the parameter scope.
    /// Earlier parameters may legitimately shadow a prelude spelling after the signature has been resolved.
    pub(in crate::typechecker) fn checked_input_contract(
        &self,
        declaration: &CanonicalSymbolId,
        slot: usize,
    ) -> Option<&AccessMode<ResolvedType>> {
        self.type_info
            .declarations
            .ownership_contracts
            .get(declaration)?
            .modes
            .iter()
            .find(|mode| {
                mode.component.parameter == Some(slot)
                    && mode.component.children.is_empty()
                    && mode.mode != ownership::OwnershipMode::Reference
            })
    }

    /// Prepare method contracts and complete valid free-function contracts before any caller body is checked. Failed
    /// signatures remain unavailable; their declaration-owned check reports the error at its normal source anchor.
    /// This uses the same canonical inventory as publication, including distinct overload declaration spans.
    pub(in crate::typechecker) fn collect_function_ownership_headers(&mut self, program: &Program) {
        self.collect_constructor_defaults(program);
        self.collect_method_ownership_headers(program);
        self.inherit_trait_input_contracts(program);
        self.collect_free_function_ownership_headers(program, None);
    }

    /// Complete each free function's contract from its collected binding. With `origin`, only the binding this
    /// module's own collection produced for the declaration counts: an imported module collects only its public
    /// functions, so a private declaration's span can still select another module's binding.
    fn collect_free_function_ownership_headers(&mut self, program: &Program, origin: Option<&SymbolOrigin>) {
        for declaration in &program.declarations {
            let Declaration::Function(function) = &declaration.node else {
                continue;
            };
            let Some(binding) = self
                .type_info
                .declarations
                .function_bindings_by_span
                .get(&declaration.span)
            else {
                continue;
            };
            let Some(identity) = binding.identity.clone() else {
                continue;
            };
            if origin.is_some_and(|origin| {
                identity.origin != *origin
                    || identity.declaration_span != declaration.span
                    || identity.declaration_name != function.name
            }) {
                continue;
            }
            let parameters: Vec<_> = binding.params.iter().map(|parameter| parameter.ty.clone()).collect();
            let route = self.result_route(&function.params, &function.return_type, function.result_source.as_ref());
            let signature = Signature {
                parameters: &function.params,
                parameter_types: &parameters,
                result: &route.result,
                result_type: &binding.return_type,
                source: route.source,
                receiver: None,
                receiver_mode: None,
            };
            if let Ok(Some(contract)) = self.checked_ownership_signature(&signature) {
                self.type_info
                    .declarations
                    .ownership_contracts
                    .insert(identity, contract);
            }
        }
    }

    /// Whether a declaration belongs to the module being checked, rather than to a module or Loaf it imports.
    fn declared_in_current_module(&self, identity: &CanonicalSymbolId) -> bool {
        identity.origin
            == self
                .symbols
                .member_declaration_identity("", SemanticSourceTargetKind::Method, Span::new(0, 0))
                .origin
    }

    /// Collect dependency function and method contracts while that module's canonical names and aliases are still in
    /// scope, so a call from another module projects the same value types as a call in the declaring module. The
    /// exact identity check excludes declarations omitted from the imported public interface.
    pub(in crate::typechecker) fn collect_imported_ownership_headers(&mut self, program: &Program) {
        let origin = self
            .symbols
            .member_declaration_identity("", SemanticSourceTargetKind::Method, Span::new(0, 0))
            .origin;
        self.type_info
            .declarations
            .ownership_contracts
            .retain(|identity, _| identity.origin != origin);
        self.collect_constructor_defaults(program);
        self.collect_method_ownership_headers(program);
        self.inherit_trait_input_contracts(program);
        self.collect_free_function_ownership_headers(program, Some(&origin));
        self.dependency_input_contracts
            .retain(|identity, _| identity.origin != origin);
        for (identity, contract) in &self.type_info.declarations.ownership_contracts {
            if identity.origin == origin
                && matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Function
                )
            {
                self.dependency_input_contracts
                    .insert(identity.clone(), contract.clone());
            }
        }
    }

    /// Prepare nominal and trait method contracts before checking callers that precede their owner declaration.
    /// The collected method's canonical identity and full declaration span select the header, including overloads
    /// and generated expansions. Failed signatures remain owned by the normal declaration diagnostic path.
    fn collect_method_ownership_headers(&mut self, program: &Program) {
        for declaration in &program.declarations {
            let (owner, methods) = match &declaration.node {
                Declaration::Model(owner) => (&owner.name, &owner.methods),
                Declaration::Class(owner) => (&owner.name, &owner.methods),
                Declaration::Enum(owner) => (&owner.name, &owner.methods),
                Declaration::Newtype(owner) => (&owner.name, &owner.methods),
                Declaration::Trait(owner) => (&owner.name, &owner.methods),
                _ => continue,
            };
            for method in methods {
                let Some((header, receiver_type)) = self.collected_ownership_method(owner, method) else {
                    continue;
                };
                let Some(identity) = header.identity else {
                    continue;
                };
                let parameters: Vec<_> = header.params.iter().map(|parameter| parameter.ty.clone()).collect();
                let route = self.result_route(
                    &method.node.params,
                    &method.node.return_type,
                    method.node.result_source.as_ref(),
                );
                let signature = Signature {
                    parameters: &method.node.params,
                    parameter_types: &parameters,
                    result: &route.result,
                    result_type: &header.return_type,
                    source: route.source,
                    receiver: method
                        .node
                        .receiver_binding
                        .as_ref()
                        .map(|binding| (binding.node.as_str(), &receiver_type)),
                    receiver_mode: method.node.receiver,
                };
                if let Ok(Some(contract)) = self.checked_ownership_signature(&signature) {
                    self.type_info
                        .declarations
                        .ownership_contracts
                        .insert(identity, contract);
                }
            }
        }
    }

    /// Borrow the collected owner's inventories, then copy only the exact source method header needed by the
    /// signature checker. Inherited, aliased and same-spelled methods cannot replace the authored declaration.
    pub(super) fn collected_ownership_method(
        &self,
        owner: &str,
        source: &Spanned<MethodDecl>,
    ) -> Option<(MethodInfo, ResolvedType)> {
        let (parameters, methods, overloads) = match self.lookup_semantic_type_info(owner) {
            Some(TypeInfo::Model(info)) => (&info.type_params, &info.methods, Some(&info.method_overloads)),
            Some(TypeInfo::Class(info)) => (&info.type_params, &info.methods, Some(&info.method_overloads)),
            Some(TypeInfo::Enum(info)) => (&info.type_params, &info.methods, Some(&info.method_overloads)),
            Some(TypeInfo::Newtype(info)) => (&info.type_params, &info.methods, Some(&info.method_overloads)),
            _ => {
                let info = self.lookup_semantic_trait_info(owner)?;
                (&info.type_params, &info.methods, None)
            }
        };
        let exact = |method: &&MethodInfo| {
            method.identity.as_ref().is_some_and(|identity| {
                identity
                    == &self.symbols.member_declaration_identity(
                        &source.node.name,
                        SemanticSourceTargetKind::Method,
                        source.span,
                    )
            })
        };
        let header = overloads
            .and_then(|inventory| inventory.get(&source.node.name))
            .and_then(|methods| methods.iter().find(exact))
            .or_else(|| methods.get(&source.node.name).filter(exact))?;
        let receiver = if parameters.is_empty() {
            ResolvedType::Named(owner.into())
        } else {
            ResolvedType::Generic(
                owner.into(),
                parameters.iter().cloned().map(ResolvedType::TypeVar).collect(),
            )
        };
        Some((header.clone(), receiver))
    }

    /// Capture the function's checked explicit contract under the same identity its callable binding owns.
    pub(in crate::typechecker) fn record_function_ownership(
        &mut self,
        function: &FunctionDecl,
        span: Span,
        parameters: &[ResolvedType],
        result: &ResolvedType,
    ) {
        let identity =
            self.symbols
                .module_declaration_identity(&function.name, SemanticSourceTargetKind::Function, span);
        let route = self.result_route(&function.params, &function.return_type, function.result_source.as_ref());
        self.record_ownership_signature(
            identity,
            Signature {
                parameters: &function.params,
                parameter_types: parameters,
                result: &route.result,
                result_type: result,
                source: route.source,
                receiver: None,
                receiver_mode: None,
            },
        );
    }

    /// Abstract and concrete methods use the same slot and field-identity contract; a receiver is a distinct slot.
    pub(in crate::typechecker) fn record_method_ownership(
        &mut self,
        method: &MethodDecl,
        span: Span,
        parameters: &[ResolvedType],
        result: &ResolvedType,
        receiver_type: &ResolvedType,
    ) {
        let identity = self
            .symbols
            .member_declaration_identity(&method.name, SemanticSourceTargetKind::Method, span);
        let route = self.result_route(&method.params, &method.return_type, method.result_source.as_ref());
        self.record_ownership_signature(
            identity,
            Signature {
                parameters: &method.params,
                parameter_types: parameters,
                result: &route.result,
                result_type: result,
                source: route.source,
                receiver: method
                    .receiver_binding
                    .as_ref()
                    .map(|binding| (binding.node.as_str(), receiver_type)),
                receiver_mode: method.receiver,
            },
        );
    }

    /// Retain structurally checked metadata even when the body is refused, without inventing a source proof.
    fn record_ownership_signature(&mut self, identity: CanonicalSymbolId, signature: Signature<'_>) {
        if !self.type_info.declarations.ownership_contracts.contains_key(&identity) {
            match self.checked_ownership_signature(&signature) {
                Ok(Some(contract)) => {
                    self.type_info
                        .declarations
                        .ownership_contracts
                        .insert(identity.clone(), contract);
                }
                Ok(None) => return,
                Err(error) => {
                    self.errors.push(error);
                    return;
                }
            }
        }
        if signature.source.is_some()
            && let Some(contract) = self.type_info.declarations.ownership_contracts.get(&identity)
            && let Err(error) = self.check_returned_view_header(contract, &signature)
        {
            self.errors.push(error);
        }
    }

    /// The type an owned result's declared source holds: the receiver's, or a `Borrowed[T]` or `BorrowedMut[T]`
    /// input's underlying type.
    fn owned_result_source_type(
        contract: &CheckedOwnershipContract,
        signature: &Signature<'_>,
        slot: &SourceSlot,
        source_span: Span,
    ) -> Result<ResolvedType, CompileError> {
        Ok(match slot {
            SourceSlot::Receiver => signature
                .receiver
                .map(|(_, receiver)| receiver.clone())
                .ok_or_else(|| Self::ownership_source_error("Result source receiver is absent", source_span))?,
            SourceSlot::Parameter(slot) => {
                let input = contract
                    .modes
                    .iter()
                    .find(|mode| mode.component.parameter == Some(*slot) && mode.component.children.is_empty());
                match input.map(|mode| mode.mode) {
                    Some(ownership::OwnershipMode::Borrowed | ownership::OwnershipMode::BorrowedMut) => {
                        input.map(|mode| mode.underlying.clone()).ok_or_else(|| {
                            Self::ownership_source_error(
                                "An owned result's source must be a borrowed input",
                                source_span,
                            )
                        })?
                    }
                    _ => {
                        return Err(Self::ownership_source_error(
                            "An owned result's source must be a Borrowed[T] or BorrowedMut[T] input",
                            source_span,
                        ));
                    }
                }
            }
        })
    }

    /// The type a returned view's declared source holds. The source must grant the view's access: an exclusive view
    /// needs a `mut self` receiver or a `BorrowedMut[T]` input, and an owned or ordinary input cannot back a view.
    fn view_source_type(
        contract: &CheckedOwnershipContract,
        signature: &Signature<'_>,
        slot: &SourceSlot,
        exclusive: bool,
        source_span: Span,
    ) -> Result<ResolvedType, CompileError> {
        Ok(match slot {
            SourceSlot::Receiver => {
                let (_, receiver) = signature
                    .receiver
                    .ok_or_else(|| Self::ownership_source_error("Result source receiver is absent", source_span))?;
                if exclusive && signature.receiver_mode != Some(Receiver::Mutable) {
                    return Err(Self::ownership_source_error(
                        "Reference[T] requires exclusive access to its source; declare the receiver `mut self`",
                        source_span,
                    ));
                }
                receiver.clone()
            }
            SourceSlot::Parameter(slot) => {
                let input = contract
                    .modes
                    .iter()
                    .find(|mode| mode.component.parameter == Some(*slot) && mode.component.children.is_empty());
                let refusal = match input.map(|mode| mode.mode) {
                    Some(ownership::OwnershipMode::BorrowedMut) => None,
                    Some(ownership::OwnershipMode::Borrowed) if !exclusive => None,
                    Some(ownership::OwnershipMode::Borrowed) => {
                        Some("Reference[T] requires exclusive access to its source; a Borrowed[T] input is shared")
                    }
                    Some(ownership::OwnershipMode::Owned) => {
                        Some("An Owned[T] input is consumed by the call; a returned view cannot borrow from it")
                    }
                    _ => Some("A returned view's source must be a Borrowed[T] or BorrowedMut[T] input"),
                };
                match (refusal, input) {
                    (None, Some(input)) => input.underlying.clone(),
                    (refusal, _) => {
                        return Err(Self::ownership_source_error(
                            refusal.unwrap_or("A returned view's source must be a borrowed input"),
                            source_span,
                        ));
                    }
                }
            }
        })
    }

    /// The value a body returns when its declaration's result is a direct returned view; otherwise the result.
    /// A malformed relation keeps the written result; its declaration check reports the refusal.
    pub(in crate::typechecker) fn returned_value_type(
        &self,
        identity: &CanonicalSymbolId,
        result: &ResolvedType,
    ) -> ResolvedType {
        let contract = self.type_info.declarations.ownership_contracts.get(identity);
        crate::ownership_metadata::result_expression_type(contract, result).unwrap_or_else(|_| result.clone())
    }

    /// Project a selected declaration's returned view into the call's value type, as for its inputs. The published
    /// result metadata keeps the mode; the call's relation is checked against the declaration's contract.
    pub(in crate::typechecker) fn ownership_call_value_result(
        &self,
        identity: Option<&CanonicalSymbolId>,
        result: &ResolvedType,
        span: Span,
    ) -> Result<Option<ResolvedType>, CompileError> {
        let Some(contract) =
            identity.and_then(|identity| self.type_info.declarations.ownership_contracts.get(identity))
        else {
            return Ok(None);
        };
        let refusal = |reason: &str| CompileError::type_error(reason.into(), span).with_stable_code("INCAN-T0123");
        if crate::ownership_metadata::returned_view(Some(contract))
            .map_err(refusal)?
            .is_none()
            && crate::ownership_metadata::owned_result(Some(contract))
                .map_err(refusal)?
                .is_none()
        {
            return Ok(None);
        }
        crate::ownership_metadata::result_expression_type(Some(contract), result)
            .map(Some)
            .map_err(refusal)
    }

    /// Resolve immutable header obligations without publishing diagnostics or consulting a callee's statements.
    /// Declaration checking owns refusals; successful contracts can be consumed regardless of source order.
    fn checked_ownership_signature(
        &self,
        signature: &Signature<'_>,
    ) -> Result<Option<CheckedOwnershipContract>, CompileError> {
        let mut contract = OwnershipContract {
            schema_version: 1,
            modes: Vec::new(),
            result_source: None,
        };
        for (slot, (parameter, ty)) in signature.parameters.iter().zip(signature.parameter_types).enumerate() {
            let mut aliases = BTreeMap::new();
            self.ownership_alias_identities(&parameter.node.ty.node, &mut aliases);
            self.collect_ownership_modes(
                ty,
                TypeComponent {
                    parameter: Some(slot),
                    children: Vec::new(),
                },
                &aliases,
                &mut contract,
            );
        }
        let mut aliases = BTreeMap::new();
        self.ownership_alias_identities(&signature.result.node, &mut aliases);
        self.collect_ownership_modes(
            signature.result_type,
            TypeComponent {
                parameter: None,
                children: Vec::new(),
            },
            &aliases,
            &mut contract,
        );
        if self.direct_nominal_view_type(signature.result_type)
            && !contract.modes.iter().any(|mode| mode.component.parameter.is_none())
        {
            contract.modes.push(AccessMode {
                mode: incan_lang::lang::types::ownership::OwnershipMode::Owned,
                component: TypeComponent {
                    parameter: None,
                    children: Vec::new(),
                },
                underlying: signature.result_type.clone(),
            });
        }
        let result_is_view_type = self.type_holds_borrow(signature.result_type);
        if result_is_view_type && signature.source.is_none() {
            return Err(Self::ownership_source_error(
                "A view type result requires one declared source dependency",
                signature.result.span,
            ));
        }
        if let Some(source) = signature.source {
            let root = source.node.binding.node.as_str();
            let selected = signature
                .parameters
                .iter()
                .position(|parameter| parameter.node.name == root)
                .and_then(|slot| {
                    signature
                        .parameter_types
                        .get(slot)
                        .map(|ty| (SourceSlot::Parameter(slot), ty))
                })
                .or_else(|| {
                    signature
                        .receiver
                        .filter(|(name, _)| *name == root)
                        .map(|(_, ty)| (SourceSlot::Receiver, ty))
                });
            let Some((slot, ty)) = selected else {
                return Err(Self::ownership_source_error(
                    "Result source must name this declaration's parameter or receiver",
                    source.node.binding.span,
                ));
            };
            let (fields, held) = self.resolve_ownership_source_fields(ty, source)?;
            let result_mode = contract.modes.iter().find(|mode| mode.component.parameter.is_none());
            let aggregate = result_mode.is_some_and(|mode| {
                if crate::ownership_metadata::builtin_carrier_payload(signature.result_type, &mode.component.children)
                    .is_some()
                {
                    return self.carrier_needs_reference_storage(signature, &contract, &slot, &held, &mode.underlying);
                }
                let [component] = mode.component.children.as_slice() else {
                    return !mode.component.children.is_empty();
                };
                !signature
                    .result_type
                    .tuple_elements()
                    .is_some_and(|elements| *component < elements.len())
            });
            contract.result_source = Some(ResultDependency {
                slot,
                fields,
                aggregate,
            });
        }
        if contract.modes.is_empty() && contract.result_source.is_none() {
            return Ok(None);
        }
        if let Err(reason) = contract.validate(signature.parameters.len(), signature.receiver.is_some()) {
            return Err(Self::ownership_source_error(reason, signature.result.span));
        }
        Ok(Some(contract))
    }

    /// Keep alias declaration identities from being reinterpreted after a consumer shadows a prelude spelling.
    fn ownership_alias_identities(&self, annotation: &Type, identities: &mut BTreeMap<String, CanonicalSymbolId>) {
        match annotation {
            Type::Simple(name) | Type::Generic(name, _) => {
                if let Some(alias) = self.type_aliases.get(name) {
                    identities.extend(alias.nominal_identities.clone());
                }
                if let Type::Generic(_, arguments) = annotation {
                    for argument in arguments {
                        self.ownership_alias_identities(&argument.node, identities);
                    }
                }
            }
            Type::DottedGeneric(_, arguments) | Type::Tuple(arguments) => {
                for argument in arguments {
                    self.ownership_alias_identities(&argument.node, identities);
                }
            }
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) => {
                self.ownership_alias_identities(&inner.node, identities)
            }
            Type::Function(parameters, result) => {
                for parameter in parameters {
                    self.ownership_alias_identities(&parameter.node, identities);
                }
                self.ownership_alias_identities(&result.node, identities);
            }
            _ => {}
        }
    }

    /// Visit checked type components in declaration order, preserving mode identity independently of presentation.
    fn collect_ownership_modes(
        &self,
        ty: &ResolvedType,
        component: TypeComponent,
        aliases: &BTreeMap<String, CanonicalSymbolId>,
        contract: &mut CheckedOwnershipContract,
    ) {
        let children: Vec<&ResolvedType> = match ty {
            ResolvedType::Generic(name, arguments) => {
                let mode = match aliases.get(name) {
                    Some(identity) if identity.origin == SymbolOrigin::Builtin => {
                        ownership::from_str(&identity.declaration_name)
                    }
                    Some(_) => None,
                    None => self.explicit_ownership_mode(name),
                };
                if let Some(mode) = mode
                    && let [underlying] = arguments.as_slice()
                {
                    contract.modes.push(AccessMode {
                        mode,
                        component: component.clone(),
                        underlying: underlying.clone(),
                    });
                }
                arguments.iter().collect()
            }
            ResolvedType::Tuple(elements) => elements.iter().collect(),
            ResolvedType::Function(parameters, result) => {
                for (slot, parameter) in parameters.iter().enumerate() {
                    let mut input = component.clone();
                    input.children.push(slot);
                    // This mode governs invocation of the value. A nested mode in its referent still needs
                    // the holder's structural checks.
                    let value = if !parameter.is_mut
                        && let Some((_, value)) = self.function_input_mode(&parameter.ty)
                    {
                        input.children.push(0);
                        value
                    } else {
                        &parameter.ty
                    };
                    self.collect_ownership_modes(value, input, aliases, contract);
                }
                let mut output = component;
                output.children.push(parameters.len());
                self.collect_ownership_modes(result, output, aliases, contract);
                return;
            }
            ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner)
            | ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::TypeToken(inner) => vec![inner],
            ResolvedType::FrozenDict(key, value) => vec![key, value],
            _ => Vec::new(),
        };
        for (slot, child) in children.into_iter().enumerate() {
            let mut nested = component.clone();
            nested.children.push(slot);
            self.collect_ownership_modes(child, nested, aliases, contract);
        }
    }

    /// Return whether a value of `ty` stores an explicit or transitive borrow. Nominal declarations are the single
    /// source of their storage shape: generic arguments are substituted into fields, variant payloads or a newtype's
    /// underlying type before recursion, and declaration cycles do not manufacture a view.
    pub(in crate::typechecker) fn type_holds_borrow(&self, ty: &ResolvedType) -> bool {
        self.borrow_layout_query(ty, false)
    }

    /// Return whether the complete result is one user-defined nominal whose stored layout carries a borrow. Builtin
    /// carriers keep their recursive ownership modes; class, model, enum and newtype values own their aggregate
    /// storage even when one of its fields retains the declared source.
    fn direct_nominal_view_type(&self, ty: &ResolvedType) -> bool {
        let name = match ty {
            ResolvedType::Named(name) => name.as_str(),
            ResolvedType::Generic(name, _) if self.explicit_ownership_mode(name).is_none() => name.as_str(),
            _ => return false,
        };
        if !matches!(
            self.lookup_type_info(name),
            Some(TypeInfo::Class(_) | TypeInfo::Model(_) | TypeInfo::Enum(_) | TypeInfo::Newtype(_))
        ) {
            return false;
        }
        self.borrow_layout_query(ty, true)
    }

    /// Classify one concrete type against the current program's immutable nominal storage graph.
    ///
    /// `nominal_only` excludes otherwise-unused generic arguments when the caller is asking specifically about the
    /// fields stored by a user-defined nominal. A false result reached through a declaration cycle is cached only when
    /// the complete top-level traversal found no borrow anywhere in the reachable graph.
    fn borrow_layout_query(&self, ty: &ResolvedType, nominal_only: bool) -> bool {
        let key = (ty.clone(), nominal_only);
        if let Some(holds) = self.view_type_cache.borrow().get(&key).copied() {
            return holds;
        }
        let mut visiting = HashSet::new();
        let mut completed = HashMap::new();
        let mut seen = HashSet::new();
        let (holds, _) = if nominal_only {
            match ty {
                ResolvedType::Named(name) => {
                    self.nominal_type_holds_borrow(ty, name, &[], &mut visiting, &mut completed, &mut seen)
                }
                ResolvedType::Generic(name, arguments) => {
                    self.nominal_type_holds_borrow(ty, name, arguments, &mut visiting, &mut completed, &mut seen)
                }
                _ => (false, true),
            }
        } else {
            self.type_holds_borrow_inner(ty, &mut visiting, &mut completed, &mut seen)
        };
        if !holds {
            completed.extend(seen.into_iter().map(|seen_key| (seen_key, false)));
        }
        self.view_type_cache.borrow_mut().extend(completed);
        holds
    }

    /// Traverse one checked storage shape while memoizing every complete concrete result.
    ///
    /// The boolean pair is `(holds_borrow, traversal_complete)`. Meeting an active nominal cycle returns an
    /// incomplete false result; any positive path is conclusive and therefore complete.
    fn type_holds_borrow_inner(
        &self,
        ty: &ResolvedType,
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let key = (ty.clone(), false);
        if let Some(holds) = completed
            .get(&key)
            .copied()
            .or_else(|| self.view_type_cache.borrow().get(&key).copied())
        {
            return (holds, true);
        }
        seen.insert(key.clone());
        let result = match ty {
            ResolvedType::Generic(name, arguments) if self.explicit_ownership_mode(name).is_some() => {
                let direct = matches!(
                    self.explicit_ownership_mode(name),
                    Some(
                        incan_lang::lang::types::ownership::OwnershipMode::Borrowed
                            | incan_lang::lang::types::ownership::OwnershipMode::BorrowedMut
                            | incan_lang::lang::types::ownership::OwnershipMode::Reference
                    )
                );
                if direct {
                    (true, true)
                } else {
                    self.any_type_holds_borrow(arguments, visiting, completed, seen)
                }
            }
            ResolvedType::Named(name) => self.nominal_type_holds_borrow(ty, name, &[], visiting, completed, seen),
            ResolvedType::Generic(name, arguments) => {
                let nominal = self.nominal_type_holds_borrow(ty, name, arguments, visiting, completed, seen);
                if nominal.0 {
                    nominal
                } else {
                    let nested = self.any_type_holds_borrow(arguments, visiting, completed, seen);
                    if nested.0 {
                        nested
                    } else {
                        (false, nominal.1 && nested.1)
                    }
                }
            }
            ResolvedType::Tuple(elements) => self.any_type_holds_borrow(elements, visiting, completed, seen),
            ResolvedType::Ref(_) | ResolvedType::RefMut(_) => (false, true),
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) | ResolvedType::TypeToken(inner) => {
                self.type_holds_borrow_inner(inner, visiting, completed, seen)
            }
            ResolvedType::FrozenDict(key, value) => {
                let children = [key.as_ref().clone(), value.as_ref().clone()];
                self.any_type_holds_borrow(&children, visiting, completed, seen)
            }
            ResolvedType::Function(_, _)
            | ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::TypeVar(_)
            | ResolvedType::SelfType
            | ResolvedType::Trait(_)
            | ResolvedType::RustPath(_)
            | ResolvedType::CallSiteInfer
            | ResolvedType::Unknown => (false, true),
        };
        if result.0 || result.1 {
            completed.insert(key, result.0);
        }
        result
    }

    /// Traverse concrete child types, preserving whether a false result encountered an active declaration cycle.
    fn any_type_holds_borrow(
        &self,
        types: &[ResolvedType],
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let mut complete = true;
        for ty in types {
            let result = self.type_holds_borrow_inner(ty, visiting, completed, seen);
            if result.0 {
                return (true, true);
            }
            complete &= result.1;
        }
        (false, complete)
    }

    /// Traverse the stored members of one concrete nominal instantiation with its declaration parameters substituted.
    fn nominal_type_holds_borrow(
        &self,
        concrete: &ResolvedType,
        name: &str,
        arguments: &[ResolvedType],
        visiting: &mut HashSet<ResolvedType>,
        completed: &mut HashMap<(ResolvedType, bool), bool>,
        seen: &mut HashSet<(ResolvedType, bool)>,
    ) -> (bool, bool) {
        let key = (concrete.clone(), true);
        if let Some(holds) = completed
            .get(&key)
            .copied()
            .or_else(|| self.view_type_cache.borrow().get(&key).copied())
        {
            return (holds, true);
        }
        seen.insert(key.clone());
        if !visiting.insert(concrete.clone()) {
            return (false, false);
        }
        let stored = match self.lookup_type_info(name) {
            Some(TypeInfo::Model(info)) => {
                let substitution = type_param_subst_map(&info.type_params, arguments);
                info.field_order
                    .iter()
                    .filter_map(|field_name| info.fields.get(field_name))
                    .map(|field| substitute_resolved_type(&field.ty, &substitution))
                    .collect()
            }
            Some(TypeInfo::Class(info)) => {
                let substitution = type_param_subst_map(&info.type_params, arguments);
                info.field_order
                    .iter()
                    .filter_map(|field_name| info.fields.get(field_name))
                    .map(|field| substitute_resolved_type(&field.ty, &substitution))
                    .collect()
            }
            Some(TypeInfo::Enum(info)) => {
                let substitution = type_param_subst_map(&info.type_params, arguments);
                info.variants
                    .iter()
                    .filter_map(|variant| info.variant_fields.get(variant))
                    .flatten()
                    .map(|field| substitute_resolved_type(field, &substitution))
                    .collect()
            }
            Some(TypeInfo::Newtype(info)) => {
                let substitution = type_param_subst_map(&info.type_params, arguments);
                vec![substitute_resolved_type(&info.underlying, &substitution)]
            }
            _ => Vec::new(),
        };
        let result = self.any_type_holds_borrow(&stored, visiting, completed, seen);
        visiting.remove(concrete);
        if result.0 || result.1 {
            completed.insert(key, result.0);
        }
        result
    }

    /// Resolve only stored fields through the checked nominal table, substituting the owner's generic arguments.
    fn resolve_ownership_source_fields(
        &self,
        root: &ResolvedType,
        source: &Spanned<ResultSource>,
    ) -> Result<(Vec<CanonicalSymbolId>, ResolvedType), CompileError> {
        let mut ty = root.clone();
        let mut fields = Vec::new();
        for field in &source.node.fields {
            while let ResolvedType::Generic(name, arguments) = &ty {
                if self.explicit_ownership_mode(name).is_none() || arguments.len() != 1 {
                    break;
                }
                ty = arguments[0].clone();
            }
            let selected = match &ty {
                ResolvedType::Named(name) | ResolvedType::Generic(name, _) => {
                    let (parameters, fields) = match self.lookup_type_info(name) {
                        Some(TypeInfo::Model(owner)) => (&owner.type_params, &owner.fields),
                        Some(TypeInfo::Class(owner)) => (&owner.type_params, &owner.fields),
                        _ => {
                            return Err(Self::ownership_source_error(
                                "Result source field requires a checked model or class",
                                field.span,
                            ));
                        }
                    };
                    fields.get(&field.node).map(|info| {
                        let arguments = match &ty {
                            ResolvedType::Generic(_, arguments) => arguments.as_slice(),
                            _ => &[],
                        };
                        (
                            info.identity.clone(),
                            substitute_resolved_type(&info.ty, &type_param_subst_map(parameters, arguments)),
                        )
                    })
                }
                _ => None,
            };
            let Some((Some(identity), next_type)) = selected else {
                return Err(Self::ownership_source_error(
                    "Result source path must name an existing stored field with a checked declaration identity",
                    field.span,
                ));
            };
            fields.push(identity);
            ty = next_type;
        }
        Ok((fields, ty))
    }

    /// Report malformed source relationships consistently for direct and alias-expanded signatures.
    fn ownership_source_error(message: &str, span: Span) -> CompileError {
        CompileError::type_error(message.to_owned(), span).with_stable_code("INCAN-T0124")
    }
}
