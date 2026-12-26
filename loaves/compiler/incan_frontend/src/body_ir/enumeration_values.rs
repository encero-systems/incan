//! Eager indexed collection of a source with retained structural or native iteration hooks.

use super::args::fixed_elements;
use super::{AbiV0RuntimeRequirement, BodyBuilder, IncanPrimitiveType, IncanType, ast, bir, hir_span};
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::list_methods::{self, ListMethodId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};

impl BodyBuilder<'_, '_> {
    /// Keep a checked general iterable's exact initializer and poll in ordinary Body IR, rather than asking the
    /// builtin native collection ABI to reconstruct its user or foreign methods. Builtin views retain their direct
    /// lowering route, and a same-spelled authored call never enters this normalization.
    pub(super) fn lower_checked_enumeration_value(
        &mut self,
        arguments: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        if self.type_info.resolved_builtin_call(span) != Some(BuiltinFnId::Enumerate) {
            return None;
        }
        let [ast::CallArg::Positional(source)] = arguments else {
            return None;
        };
        let custom = self.type_info.rust.iteration_hooks.contains_key(&source.span)
            || self.type_info.protocol_iteration(source.span).is_some()
            || self.type_info.protocols.body_ir_iterations.contains_key(&source.span);
        if !custom {
            return None;
        }
        Some(match self.collect_enumerated_protocol(source, span, scope, out) {
            Ok(value) => value,
            Err(reason) => self.unsupported_operand(reason, scope, hir_span(span), out),
        })
    }

    /// Evaluate the iterator once and append its owned items through the same list operation as a comprehension.
    /// The existing scope/liveness pass releases the iterator and intermediates; only the result escapes.
    fn collect_enumerated_protocol(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        call_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        let span = hir_span(call_span);
        let result_type = self.resolve_ty(call_span);
        let pair_type = result_type
            .collection_arguments(CollectionTypeId::List)
            .and_then(|arguments| arguments.first())
            .cloned()
            .ok_or("checked enumeration without list result")?;
        let item_type = super::refusals::tuple_element_types(&pair_type, 2)[1].clone();
        let (iterator, _, _) = self.initialize_general_iterator(source, source.span, true, scope, span, out)?;
        let result = self.push_assign_temp(
            bir::Rvalue::Aggregate(bir::AggregateKind::List, Vec::new()),
            result_type.clone(),
            scope,
            span,
            out,
        );
        let bir::Operand::Place(result_read) = result else {
            return Err("enumeration list without storage".into());
        };
        let result = result_read.place.local_id().ok_or("enumeration list without local")?;
        let index_type = IncanType::Primitive(IncanPrimitiveType::Int);
        let index = self.new_temp(index_type.clone(), scope, span);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(index),
                rvalue: bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::Int(0))),
            },
            span,
        });
        let loop_scope = self.new_scope(Some(scope), span);
        let item = self.new_temp(item_type, loop_scope, span);
        let mut statements = Vec::new();
        self.loop_break_targets.push(None);
        self.loop_scopes.push(loop_scope);
        self.loop_continue_actions.push(Vec::new());
        let polled =
            self.lower_checked_iteration_poll(source.span, iterator, item, false, loop_scope, span, &mut statements);
        self.loop_break_targets.pop();
        self.loop_scopes.pop();
        self.loop_continue_actions.pop();
        polled?;
        let pair = self.push_assign_temp(
            bir::Rvalue::Aggregate(
                bir::AggregateKind::Tuple,
                fixed_elements(vec![
                    bir::Operand::place(bir::Place::from_local(index), bir::OwnershipFact::Copy, false),
                    bir::Operand::place(bir::Place::from_local(item), bir::OwnershipFact::Move, true),
                ]),
            ),
            pair_type,
            loop_scope,
            span,
            &mut statements,
        );
        statements.push(bir::Statement {
            kind: bir::StatementKind::Call {
                destination: None,
                callee: bir::Callee::Method(bir::MethodTarget {
                    canonical: Some(crate::symbols::canonical_builtin_member_identity(
                        collections::as_str(CollectionTypeId::List),
                        list_methods::as_str(ListMethodId::Append),
                    )),
                    operation: Some(bir::ReflectionOperation::Builtin(BuiltinMethodId::List(
                        ListMethodId::Append,
                    ))),
                    ..bir::MethodTarget::synthesized("push")
                }),
                args: fixed_elements(vec![
                    bir::Operand::place(bir::Place::from_local(result), bir::OwnershipFact::MutBorrow, false),
                    pair,
                ]),
                may_panic: false,
            },
            span,
        });
        statements.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(index),
                rvalue: bir::Rvalue::BinaryOp(
                    bir::BinOp::Add,
                    bir::Operand::place(bir::Place::from_local(index), bir::OwnershipFact::Copy, false),
                    bir::Operand::Constant(bir::Constant::Int(1)),
                ),
            },
            span,
        });
        out.push(bir::Statement {
            kind: bir::StatementKind::Loop {
                body: bir::Block {
                    scope: loop_scope,
                    stmts: statements,
                },
            },
            span,
        });
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        Ok(self.temp_operand(result, &result_type))
    }
}
