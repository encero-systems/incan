//! Close an empty local list at its first typed append and publish the type through ordinary checked facts.

use super::TypeChecker;
use crate::ast::{AssignmentStmt, CallArg, Expr, Span, Spanned};
use crate::diagnostics::errors;
use crate::symbols::{ResolvedType, SymbolKind};
use crate::typechecker::helpers::list_ty;
use crate::typechecker::type_info::{OpenEmptyList, OpenEmptyListRead};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;

impl TypeChecker {
    /// Watch an exact unannotated empty initializer. A contextual collection expression already has an owner.
    pub(in crate::typechecker) fn watch_empty_list(&mut self, assignment: &AssignmentStmt, statement: Span) {
        if assignment.ty.is_some()
            || !matches!(&unparenthesized(&assignment.value).node, Expr::List(xs) if xs.is_empty())
        {
            return;
        }
        let Some(identity) = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .cloned()
        else {
            return;
        };
        self.type_info.expressions.open_empty_lists.insert(
            identity,
            OpenEmptyList {
                initializer: assignment.value.span,
                statement,
                reads: Vec::new(),
                first_write: None,
            },
        );
    }

    /// Retain the checked receiver spans already read while a local's element was open, including its fixing call.
    pub(super) fn note_open_empty_list_read(&mut self, span: Span) {
        if self.type_info.expressions.open_empty_lists.is_empty() {
            return;
        }
        let Some(identity) = self.type_info.references.resolved_identities.get(&span) else {
            return;
        };
        if let Some(binding) = self.type_info.expressions.open_empty_lists.get_mut(identity) {
            binding.reads.push(OpenEmptyListRead {
                span,
                needs_element: true,
            });
        }
    }

    /// A builtin length reads the container without choosing, inspecting, or converting an element.
    pub(super) fn note_open_empty_list_length(&mut self, receiver: &Spanned<Expr>) {
        if self.type_info.expressions.open_empty_lists.is_empty() {
            return;
        }
        let span = unparenthesized(receiver).span;
        let Some(identity) = self.type_info.references.resolved_identities.get(&span) else {
            return;
        };
        if let Some(binding) = self.type_info.expressions.open_empty_lists.get_mut(identity)
            && let Some(read) = binding.reads.iter_mut().rfind(|read| read.span == span)
        {
            read.needs_element = false;
        }
    }

    /// Use the value of a successfully selected builtin append as the type source for its exact lexical receiver.
    /// Following reads and further appends use the ordinary typed list rules.
    pub(super) fn infer_empty_list_append(&mut self, receiver: &Spanned<Expr>, arguments: &[CallArg], span: Span) {
        if self.type_info.expressions.open_empty_lists.is_empty()
            || self.type_info.resolved_builtin_method_call(span) != Some(BuiltinMethodId::List(ListMethodId::Append))
        {
            return;
        }
        let receiver = unparenthesized(receiver);
        let (Expr::Ident(name), [CallArg::Positional(value)]) = (&receiver.node, arguments) else {
            return;
        };
        let Some(identity) = self.type_info.resolved_identity(receiver.span) else {
            return;
        };
        if !self.type_info.expressions.open_empty_lists.contains_key(identity) {
            return;
        }
        let Some(element) = self.body_ir_checked_value_type(value.span) else {
            return;
        };
        if !self.value_type_is_closed(element, true) || matches!(element, ResolvedType::Never) {
            return;
        }
        let element = element.clone();
        let identity = identity.clone();
        let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get_mut(id)) else {
            return;
        };
        let SymbolKind::Variable(info) = &mut symbol.kind else {
            return;
        };
        let Some(binding) = self.type_info.expressions.open_empty_lists.remove(&identity) else {
            return;
        };

        // ---- The declaration and its reads have one checked type ----
        let ty = list_ty(element);
        info.ty = ty.clone();
        let earlier_use = binding
            .reads
            .iter()
            .filter(|read| read.needs_element && read.span != receiver.span)
            .map(|read| read.span)
            .chain(binding.first_write)
            .min_by_key(|span| (span.start, span.end));
        if let Some(use_span) = earlier_use {
            self.errors.push(errors::empty_list_without_element_type(
                name,
                identity.declaration_span,
                Some(use_span),
            ));
        }
        self.record_assignment_binding_type(binding.statement, ty.clone());
        self.type_info
            .record_resolved_write_identity(identity.declaration_span, name, identity.clone(), ty.clone());
        self.type_info
            .expressions
            .body_ir_binding_types
            .insert(identity, ty.clone());
        self.record_closed_empty_list_expression(binding.initializer, &ty);
        for read in binding.reads {
            self.record_closed_empty_list_expression(read.span, &ty);
        }
    }

    /// Keep a previously checked empty expression and its executable carrier in agreement with the settled type.
    fn record_closed_empty_list_expression(&mut self, span: Span, ty: &ResolvedType) {
        self.record_expr_type(span, ty.clone());
        self.type_info.expressions.body_ir_expr_types.insert(span, ty.clone());
    }

    /// Refuse each still-open initializer at its own declaration before the general missing-type guard runs.
    pub(in crate::typechecker) fn refuse_open_empty_lists(&mut self) {
        let mut lists: Vec<_> = std::mem::take(&mut self.type_info.expressions.open_empty_lists)
            .into_keys()
            .collect();
        lists.sort_unstable_by_key(|identity| (identity.declaration_span.start, identity.declaration_span.end));
        self.errors.extend(lists.into_iter().map(|identity| {
            errors::empty_list_without_element_type(&identity.declaration_name, identity.declaration_span, None)
        }));
    }
}

/// Parentheses preserve the same initializer or receiver and confer no separate binding identity.
fn unparenthesized(mut expression: &Spanned<Expr>) -> &Spanned<Expr> {
    while let Expr::Paren(inner) = &expression.node {
        expression = inner;
    }
    expression
}
