//! Typecheck the deferred invocation under its own checked callable owner.

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{
    CanonicalSymbolId, IncanInputAccess, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace,
};

use crate::ast::{Expr, Param, Span, Spanned};
use crate::diagnostics::CompileError;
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

    /// Inspect only this declaration's source expressions for checked nested environments. Unrelated or imported
    /// flow owners never increase the work of deciding whether this body must preserve capture dependencies.
    pub(super) fn checked_nested_environment(&self, body: &[Spanned<crate::ast::Statement>]) -> bool {
        crate::ast_walk::any_spanned_expr_in_body(body, |expression, span| {
            self.checked_environment_capture(expression, span)
        })
    }

    /// A closure's own body needs the same proof when it constructs another checked environment, even if its final
    /// result is fresh or Copy. The walk reads the current expression tree, not the compilation's flow inventory.
    fn closure_body_environment(&self, body: &Spanned<Expr>) -> bool {
        crate::ast_walk::any_spanned_expr_in_expr(body, |expression, span| {
            self.checked_environment_capture(expression, span)
        })
    }

    /// Use the exact closure owner's retained flow and checked captures. A source expression cannot borrow another
    /// declaration's proof merely because their positions overlap. A thread-bound native environment also needs its
    /// construction proof when its read-only invocation had no ownership effects to retain.
    fn checked_environment_capture(&self, expression: &Expr, span: Span) -> bool {
        matches!(expression, Expr::Closure(..))
            && (self
                .type_info
                .closure_input_owner(span)
                .is_some_and(|owner| self.type_info.protocols.explicit_input_flow.contains_key(owner))
                || self
                    .type_info
                    .rust
                    .closure_storage
                    .get(&span)
                    .is_some_and(|storage| storage.move_capture && (storage.send || storage.sync)))
            && self
                .closure_captures(span)
                .is_some_and(|captures| captures.iter().any(|capture| !self.input_copy_value(&capture.ty)))
    }

    /// Check every body that can transfer a non-Copy capture. A fresh or Copy result does not prove that earlier
    /// evaluation left its captures intact: constructing a value before cloning or observing it may consume them.
    /// The invocation graph, rather than a result-shape heuristic, decides which captures actually transfer.
    pub(super) fn closure_captures_need_flow(&self, span: Span) -> bool {
        self.closure_captures(span)
            .is_some_and(|captures| captures.iter().any(|capture| !self.input_copy_value(&capture.ty)))
    }

    /// Results that directly expose a capture keep the original strict input proof. A body's fresh intermediates
    /// use the ordinary call profile instead; both profiles retain the same actual transfer events.
    fn closure_result_needs_flow(&self, span: Span, result: &ResolvedType, value: &Spanned<Expr>) -> bool {
        !self.input_copy_value(result) && !self.is_fresh_or_copy_value(value) && self.closure_captures_need_flow(span)
    }

    /// Keep the strict invocation contract when the projected source returns a captured owner directly.
    pub(super) fn closure_result_body_needs_flow(
        &self,
        owner: &CanonicalSymbolId,
        source: super::CallableSource<'_>,
    ) -> bool {
        if !crate::closure_body::is_closure(owner) {
            return false;
        }
        let [statement] = source.body() else { return true };
        let crate::ast::Statement::Return(Some(value)) = &statement.node else {
            return true;
        };
        self.type_info
            .declarations
            .function_bindings_by_span
            .get(&owner.declaration_span)
            .is_some_and(|binding| self.closure_result_needs_flow(owner.declaration_span, &binding.return_type, value))
    }

    /// Find fresh storage construction anywhere in this body. Even a fresh or scalar final result can evaluate
    /// storage that takes a capture first; the retained graph decides which of those inputs actually transfer.
    fn closure_constructs_storage(&self, body: &Spanned<Expr>) -> bool {
        crate::ast_walk::any_spanned_expr_in_expr(body, |expression, span| {
            matches!(
                expression,
                Expr::Constructor(..)
                    | Expr::List(..)
                    | Expr::Tuple(..)
                    | Expr::Set(..)
                    | Expr::Dict(..)
                    | Expr::ListComp(..)
                    | Expr::DictComp(..)
            ) || self.is_constructor_call(span)
        })
    }

    /// Release a checked read-only frame that adds no ownership requirement. Its source calls and body markers
    /// return to the enclosing callable exactly as when no capture proof was needed, preserving lending decisions.
    fn release_closure_frame(&mut self, identity: &CanonicalSymbolId, span: Span, previous: Option<CanonicalSymbolId>) {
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
        if self.type_holds_result_storage_loan(result) {
            self.errors.push(
                CompileError::type_error("A closure result that retains a borrow is not supported".into(), body.span)
                    .with_stable_code("INCAN-T0126")
                    .with_hint("Return an independent owned value with an explicit .clone(), or use a named function with a declared result source"),
            );
            self.deferred_callable = previous;
            return;
        }
        let static_reader = super::static_readers::value_has_static_reader(body, &self.type_info);
        let (explicit_calls, consuming_calls) = self.input_call_requirements(identity);
        let original_owns_flow = self.closure_result_needs_flow(span, result, body)
            || self.closure_body_environment(body)
            || (returns_iterator(result)
                && !static_reader
                && super::value_retains_lazy_result(body, &self.type_info, false))
            || self.type_info.declarations.ownership_contracts.contains_key(identity)
            || explicit_calls
            || consuming_calls;
        let additional_capture_flow =
            !original_owns_flow && self.closure_captures_need_flow(span) && self.closure_constructs_storage(body);
        let owns_flow = original_owns_flow || additional_capture_flow;
        if !owns_flow && !static_reader {
            self.release_closure_frame(identity, span, previous);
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
        let read_only = additional_capture_flow
            && matches!(
                self.type_info.protocols.explicit_input_flow.get(identity),
                Some(super::InputFlow::Checked { .. })
            )
            && self.type_info.closure_transfers(span).next().is_none();
        if read_only {
            // Recording the flow already journaled this owner's previous value. Remove the unused new proof
            // without cloning its graph into a second undo entry.
            self.type_info.protocols.explicit_input_flow.remove(identity);
            self.candidate_map_write(|checker| &mut checker.type_info.protocols.explicit_input_copy, identity);
            self.type_info.protocols.explicit_input_copy.remove(identity);
            self.candidate_map_write(
                |checker| &mut checker.type_info.protocols.explicit_input_type_answers,
                identity,
            );
            self.type_info.protocols.explicit_input_type_answers.remove(identity);
            self.release_closure_frame(identity, span, previous);
        } else {
            self.deferred_callable = previous;
        }
    }
}
