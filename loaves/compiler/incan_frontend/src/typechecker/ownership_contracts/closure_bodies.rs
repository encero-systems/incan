//! Typecheck the deferred invocation under its own checked callable owner.

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{
    CanonicalSymbolId, IncanInputAccess, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace,
};

use crate::ast::{Expr, Param, Span, Spanned};
use crate::ownership_metadata::{AccessMode, OwnershipContract, TypeComponent};
use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::TypeChecker;
use crate::typechecker::type_info::FunctionBindingInfo;

/// Iterator results need a source proof for list cursors created by a closure. Generator values already keep their
/// snapshot or static-reader environment through the existing deferred-value route; their element types still recurse.
pub(super) fn returns_iterator(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Generic(name, arguments) => {
            incan_lang::lang::traits::from_qualified_str(name) == Some(incan_lang::lang::traits::TraitId::Iterator)
                || arguments.iter().any(returns_iterator)
        }
        ResolvedType::Tuple(elements) => elements.iter().any(returns_iterator),
        ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => returns_iterator(inner),
        _ => false,
    }
}

impl TypeChecker {
    /// Prepare a lexical callable frame while checking the expression. The scope and expression span
    /// distinguish this frame inside the containing declaration's record.
    pub(in crate::typechecker) fn enter_closure_body(
        &mut self,
        span: Span,
        inputs: &[CallableParam],
        result: &ResolvedType,
    ) -> Option<CanonicalSymbolId> {
        let origin = self.current_body_identity()?.origin.clone();
        // Contextual argument checking may revisit the same literal in a new temporary scope. Its source
        // declaration remains the same; replacing its signature must replace the same invocation proof.
        let identity = self
            .type_info
            .declarations
            .function_bindings_by_span
            .get(&span)
            .and_then(|binding| binding.identity.as_ref())
            .filter(|identity| identity.origin == origin && crate::closure_body::is_closure(identity))
            .cloned()
            .unwrap_or_else(|| CanonicalSymbolId {
                namespace: SymbolNamespace::OrdinaryLexical,
                origin,
                declaration_span: span,
                declaration_name: crate::closure_body::name(),
                kind: SemanticSourceTargetKind::Function,
                scope_discriminant: Some(ScopeDiscriminant(self.symbols.current_scope_index())),
            });
        let modes = inputs
            .iter()
            .enumerate()
            .filter_map(|(slot, input)| {
                let (access, value) = self.function_input_mode(&input.ty)?;
                let mode = match access {
                    IncanInputAccess::Shared => OwnershipMode::Borrowed,
                    IncanInputAccess::Owned => OwnershipMode::Owned,
                    _ => return None,
                };
                Some(AccessMode {
                    mode,
                    component: TypeComponent {
                        parameter: Some(slot),
                        children: Vec::new(),
                    },
                    underlying: value.clone(),
                })
            })
            .collect::<Vec<_>>();
        if !modes.is_empty() {
            self.candidate_map_write(
                |checker| &mut checker.type_info.declarations.ownership_contracts,
                &identity,
            );
            self.type_info.declarations.ownership_contracts.insert(
                identity.clone(),
                OwnershipContract {
                    schema_version: 1,
                    modes,
                    result_source: None,
                },
            );
        }
        self.candidate_map_write(
            |checker| &mut checker.type_info.declarations.function_bindings_by_span,
            &span,
        );
        self.type_info.declarations.function_bindings_by_span.insert(
            span,
            FunctionBindingInfo {
                is_async: false,
                params: inputs.to_vec(),
                return_type: result.clone(),
                identity: Some(identity.clone()),
            },
        );
        self.deferred_callable = Some(identity.clone());
        Some(identity)
    }

    /// Check the deferred source with the ordinary callable ownership producer. The explicit frame's contracts
    /// remain available to lowering under the closure's declaration identity.
    pub(in crate::typechecker) fn check_closure_body(
        &mut self,
        identity: &CanonicalSymbolId,
        previous: Option<CanonicalSymbolId>,
        params: &[Spanned<Param>],
        body: &Spanned<Expr>,
        result: &ResolvedType,
    ) {
        let span = identity.declaration_span;
        let static_reader = super::static_readers::value_has_static_reader(body, &self.type_info);
        let owns_flow = (returns_iterator(result)
            && !static_reader
            && super::value_retains_lazy_result(body, &self.type_info, false))
            || self.type_info.declarations.ownership_contracts.contains_key(identity)
            || self
                .type_info
                .protocols
                .explicit_input_calls
                .of(identity)
                .any(|(_, call)| call.kind == super::InputCallKind::Explicit);
        if !owns_flow && !static_reader {
            self.deferred_callable = previous;
            let parent = self.current_body_identity().cloned();
            self.type_info
                .protocols
                .explicit_input_calls
                .reassign(identity, parent.as_ref());
            for bodies in [
                (|checker: &mut TypeChecker| &mut checker.native_borrow_bodies) as fn(&mut TypeChecker) -> &mut _,
                |checker| &mut checker.lazy_result_bodies,
                |checker| &mut checker.iteration_replacement_bodies,
                |checker| &mut checker.dictionary_lookup_bodies,
                |checker| &mut checker.entry_view_bodies,
                |checker| &mut checker.loop_item_bodies,
            ] {
                if bodies(self).contains(identity) {
                    self.candidate_set_write(bodies, identity);
                    bodies(self).remove(identity);
                    if let Some(parent) = &parent {
                        self.candidate_set_write(bodies, parent);
                        bodies(self).insert(parent.clone());
                    }
                }
            }
            self.type_info.declarations.function_bindings_by_span.remove(&span);
            return;
        }
        if let Some(binding) = self.type_info.declarations.function_bindings_by_span.get_mut(&span) {
            binding.return_type = result.clone();
        }
        if static_reader && !owns_flow {
            self.collect_type_answers();
            self.retain_type_answers(identity);
            self.deferred_callable = previous;
            return;
        }
        let function = crate::closure_body::source_function(&identity.declaration_name, params, body);
        self.record_explicit_input_flow(super::source::CallableSource::Function(&function), span);
        self.deferred_callable = previous;
    }
}
