//! Normalize checked structural hooks into ordinary calls and intrinsic option/result control flow.

use super::args::DeclaredSlot;
use super::primitives::result_error_type;
use super::{BodyBuilder, HirSourceSpan, IncanType, SemanticSourceTargetKind, ast, bir};
use crate::symbols::canonical_builtin_constructor_identity;
use crate::typechecker::BodyIrProtocolCallInfo;
use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::CollectionTypeId;

impl BodyBuilder<'_, '_> {
    /// Materialize an iterator once and retain the initializer's statement index after evaluating the source.
    /// Builtin in-place iteration can change that initializer's borrow without touching an earlier source call.
    /// Checked item-taking sources and whole temporary lists move into their iterator; custom hooks retain their
    /// declared receiver mode and report no builtin consumption.
    pub(super) fn initialize_general_iterator(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        protocol_span: ast::Span,
        custom: bool,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(bir::LocalId, usize, bool), String> {
        let iterable = self.lower_expr_to_place(expression, scope, out);
        let initializer = out.len();
        if let Some(hooks) = self.type_info.rust.iteration_hooks.get(&protocol_span).cloned() {
            let result = self.native_iteration_call(&hooks.iter, iterable, scope, span, out)?;
            return match result {
                bir::Operand::Place(read) => read
                    .place
                    .local_id()
                    .map(|local| (local, initializer, false))
                    .ok_or_else(|| "native iteration initializer without a local result".into()),
                _ => Err("native iteration initializer without a place result".into()),
            };
        }
        if custom {
            let hooks = self
                .type_info
                .protocols
                .body_ir_iterations
                .get(&protocol_span)
                .ok_or("iteration without retained checked hooks")?
                .clone();
            let result = match &hooks.iter {
                Some(hook) => self.checked_protocol_call(hook, iterable, scope, span, out)?,
                None => {
                    if iterable.projection.is_empty()
                        && let Some(local) = iterable.local_id()
                        && self.locals[local.index()].origin == bir::LocalOrigin::Temporary
                    {
                        // A fresh cursor already has its private loop storage. Reusing the slot also preserves the
                        // concrete carrier selected by an adapter whose surface type is Iterator[T].
                        return Ok((local, initializer, false));
                    }
                    let iterator = self.new_temp(self.retained_expression_type(expression), scope, span);
                    out.push(bir::Statement {
                        kind: bir::StatementKind::Assign {
                            place: bir::Place::from_local(iterator),
                            rvalue: bir::Rvalue::Use(bir::Operand::place(iterable, bir::OwnershipFact::Move, true)),
                        },
                        span,
                    });
                    bir::Operand::place(bir::Place::from_local(iterator), bir::OwnershipFact::Move, true)
                }
            };
            return match result {
                bir::Operand::Place(read) => read
                    .place
                    .local_id()
                    .map(|local| (local, initializer, false))
                    .ok_or_else(|| "iteration initializer without a local result".into()),
                _ => Err("iteration initializer without a place result".into()),
            };
        }
        let iterator_type = self.retained_expression_type(expression);
        let taking = self.type_info.for_loop_takes_items(protocol_span)
            || self.temporary_list_iterable(&iterable, &iterator_type);
        let iterable = if !taking && self.alias_shares_cursor(&iterable, &iterator_type) {
            self.own_cursor(iterable, iterator_type.clone(), scope, span, out)
        } else {
            iterable
        };
        let initializer = out.len();
        let iterator = self.new_temp(iterator_type, scope, span);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(iterator),
                rvalue: bir::Rvalue::Use(bir::Operand::place(
                    iterable,
                    if taking {
                        bir::OwnershipFact::Move
                    } else {
                        bir::OwnershipFact::Borrow
                    },
                    taking,
                )),
            },
            span,
        });
        Ok((iterator, initializer, taking))
    }

    /// Whether a local alias names this whole iterator or generator value too: one value read through two names
    /// (RFC 129). Traversing it advances a cursor, which the other name must not observe.
    fn alias_shares_cursor(&self, iterable: &bir::Place, ty: &IncanType) -> bool {
        matches!(ty, IncanType::Generic { base, .. }
            if base == traits::as_str(TraitId::Iterator) || base == "Generator")
            && iterable.projection.is_empty()
            && self.input_body.as_ref().is_ok_and(Option::is_some)
            && self.input_aliases.values().any(|alias| &alias.place == iterable)
    }

    /// Traverse a copy of the shared value, so each name still reads all of it. Liveness moves the value into the
    /// copy instead when no later read of it remains.
    fn own_cursor(
        &mut self,
        iterable: bir::Place,
        ty: IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Place {
        let cursor = bir::Place::from_local(self.new_temp(ty, scope, span));
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: cursor.clone(),
                rvalue: bir::Rvalue::Use(bir::Operand::place(iterable, bir::OwnershipFact::Clone, false)),
            },
            span,
        });
        cursor
    }

    /// Emit a retained native hook against the owned iteration frame, preserving its exact receiver mode.
    fn native_iteration_call(
        &mut self,
        call: &crate::typechecker::RustCheckedCall,
        receiver: bir::Place,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        let parameter = call
            .parameters
            .first()
            .ok_or("native iteration hook without a receiver")?;
        let fact = match parameter.ty {
            crate::symbols::ResolvedType::RefMut(_) => bir::OwnershipFact::MutBorrow,
            crate::symbols::ResolvedType::Ref(_) => bir::OwnershipFact::Borrow,
            _ => bir::OwnershipFact::Move,
        };
        self.emit_checked_rust_call(
            call,
            vec![bir::ArgumentElement::One(bir::Operand::place(
                receiver,
                fact,
                fact == bir::OwnershipFact::Move,
            ))],
            bir::ArgumentBinding::resolved_positional(1),
            span,
            scope,
            out,
        )
        .ok_or_else(|| "native iteration hook without a canonical identity".into())
    }

    /// Emit one retained hook through the ordinary checked argument planner and canonical call contract.
    fn checked_protocol_call(
        &mut self,
        hook: &BodyIrProtocolCallInfo,
        receiver: bir::Place,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        // ---- Checked method and argument frame ----
        let canonical = hook
            .canonical
            .as_ref()
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Method)
            .ok_or("iteration hook without a canonical method identity")?;
        let mutable = hook
            .receiver_is_mutable
            .ok_or("iteration hook without a checked instance receiver")?;
        let params = hook
            .params
            .as_ref()
            .ok_or("iteration hook without a checked signature")?;
        let declared = params.iter().map(DeclaredSlot::from_checked_param).collect();
        let (mut arguments, binding) = self.bind_declared_args("iteration hook", Some(declared), &[], scope, out)?;

        // ---- Declared receiver mode ----
        let fact = if mutable {
            bir::OwnershipFact::MutBorrow
        } else {
            bir::OwnershipFact::Borrow
        };
        arguments.insert(0, bir::ArgumentElement::One(bir::Operand::place(receiver, fact, false)));
        let returned = self.checked_type(&hook.return_type);

        // ---- Canonical call ----
        let target = bir::MethodTarget {
            native_trait_delegation: None,
            name: canonical.declaration_name.clone(),
            canonical: Some(canonical.clone()),
            intrinsic_carrier: None,
            operation: None,
            loaf_trait: None,
            trait_arguments: self.checked_trait_arguments(hook.dispatch.as_ref()),
            type_args: hook.type_args.iter().map(|ty| self.checked_type(ty)).collect(),
            binding,
        };
        Ok(self.push_call_temp(
            bir::Callee::Method(target),
            arguments,
            returned,
            scope,
            span,
            false,
            out,
        ))
    }

    /// Poll inside the loop, propagating a checked failure before moving the intrinsic Option item or breaking.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_checked_iteration_poll(
        &mut self,
        protocol_span: ast::Span,
        iterator: bir::LocalId,
        item: bir::LocalId,
        fallible: bool,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<(), String> {
        // ---- Checked result carrier ----
        let native = self.type_info.rust.iteration_hooks.get(&protocol_span).cloned();
        let (returned, polled) = if let Some(hooks) = native {
            self.native_enum_payload_bindings.insert(item);
            let returned = hooks
                .next
                .storage
                .as_ref()
                .ok_or("native iteration poll without checked storage")?
                .return_type
                .clone();
            let polled = self.native_iteration_call(&hooks.next, bir::Place::from_local(iterator), scope, span, out)?;
            (returned, polled)
        } else {
            let hook = self
                .type_info
                .protocols
                .body_ir_iterations
                .get(&protocol_span)
                .ok_or("iteration poll without retained checked hooks")?
                .next
                .clone();
            let returned = self.checked_type(&hook.return_type);
            let polled = self.checked_protocol_call(&hook, bir::Place::from_local(iterator), scope, span, out)?;
            (returned, polled)
        };
        let option_type = if fallible {
            match returned.collection_arguments(CollectionTypeId::Result) {
                Some([option_type, _]) => option_type,
                _ => return Err("fallible iteration poll without a checked Result".into()),
            }
        } else {
            &returned
        };
        if !option_type
            .collection_arguments(CollectionTypeId::Option)
            .is_some_and(|members| members.len() == 1)
        {
            return Err("iteration poll without a checked Option item".into());
        }

        // ---- Poll and preserve the error channel ----
        let option = if fallible {
            self.propagate_iteration_poll(polled, &returned, scope, span, out)?
        } else {
            polled
        };

        // ---- Own the produced item or exit on exhaustion ----
        let item_type = self.locals[item.index()].ty.clone();
        let payload = self.new_temp(item_type, scope, span);
        let some = bir::Pattern::Enum {
            canonical: Some(canonical_builtin_constructor_identity(ConstructorId::Some)),
            name: "Option".into(),
            variant: constructors::as_str(ConstructorId::Some).into(),
            fields: vec![bir::Pattern::Var(bir::PatternBinding {
                local: payload,
                fact: bir::OwnershipFact::Move,
                last_use: true,
            })],
        };
        let arms = vec![
            bir::MatchArm {
                pattern: some,
                guard_stmts: Vec::new(),
                guard: None,
                body_stmts: Vec::new(),
                result: bir::Operand::place(bir::Place::from_local(payload), bir::OwnershipFact::Move, true),
            },
            bir::MatchArm {
                pattern: bir::Pattern::Wildcard,
                guard_stmts: Vec::new(),
                guard: None,
                body_stmts: vec![bir::Statement {
                    kind: bir::StatementKind::Break { value: None },
                    span,
                }],
                result: bir::Operand::Constant(bir::Constant::Unit),
            },
        ];
        // The match result transfers the arm-local payload into the loop item. Binding the loop item inside an arm
        // would let ordinary arm cleanup drop it before the rest of the loop body reads it.
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(item),
                rvalue: bir::Rvalue::Match {
                    scrutinee: option,
                    arms,
                },
            },
            span,
        });
        Ok(())
    }

    /// Preserve the checked Result success/error channels; unsupported conversions stay explicit routing facts.
    fn propagate_iteration_poll(
        &mut self,
        operand: bir::Operand,
        returned: &IncanType,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        // ---- Exact checked channels ----
        let Some(args @ [_, _]) = returned.collection_arguments(CollectionTypeId::Result) else {
            return Err("fallible poll without a checked Result".into());
        };
        let error_routing = match result_error_type(&self.owner_return_type) {
            Some(error) if error == &args[1] => bir::TryErrorRouting::SameType {
                error_type: error.clone(),
            },
            Some(error) => bir::TryErrorRouting::ConversionRequired {
                source_error_type: args[1].clone(),
                destination_error_type: error.clone(),
            },
            None => bir::TryErrorRouting::Unresolved,
        };

        // ---- Move the successful poll into its own local ----
        let success = self.new_temp(args[0].clone(), scope, span);
        out.push(bir::Statement {
            kind: bir::StatementKind::TryPropagate {
                destination: bir::Place::from_local(success),
                operand,
                error_routing,
            },
            span,
        });
        Ok(self.temp_operand(success, &args[0]))
    }
}
