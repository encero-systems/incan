//! Close an empty local collection at its first typed write and publish the type through ordinary checked facts.

use super::TypeChecker;
use crate::ast::{AssignmentStmt, CallArg, Expr, Span, Spanned};
use crate::diagnostics::CompileError;
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{ResolvedType, SymbolKind};
use crate::typechecker::helpers::{dict_ty, list_ty, set_ty};
use crate::typechecker::type_info::{EmptyCollectionKind, OpenEmptyCollection, OpenEmptyCollectionRead};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::{dict_methods::DictMethodId, list_methods::ListMethodId, set_methods::SetMethodId};
use incan_lang::lang::types::collections::CollectionTypeId;

impl TypeChecker {
    /// Watch an exact unannotated empty initializer. Contextual expressions already have a type owner.
    pub(in crate::typechecker) fn watch_empty_collection(&mut self, assignment: &AssignmentStmt, statement: Span) {
        if assignment.ty.is_some() {
            return;
        }
        let initializer = unparenthesized(&assignment.value);
        let kind = match &initializer.node {
            Expr::List(items) if items.is_empty() => EmptyCollectionKind::List,
            Expr::Dict(entries) if entries.is_empty() => EmptyCollectionKind::Dict,
            Expr::Call(_, type_args, args) if type_args.is_empty() && args.is_empty() => {
                match self.type_info.resolved_collection_constructor(initializer.span) {
                    Some(CollectionTypeId::Dict) => EmptyCollectionKind::Dict,
                    Some(CollectionTypeId::Set) => EmptyCollectionKind::Set,
                    _ => return,
                }
            }
            _ => return,
        };
        let Some(identity) = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .cloned()
        else {
            return;
        };
        self.type_info.expressions.open_empty_collections.insert(
            identity,
            OpenEmptyCollection {
                kind,
                initializer: initializer.span,
                parentheses: parenthesized_spans(&assignment.value).collect(),
                statement,
                reads: Vec::new(),
                first_write: None,
            },
        );
    }

    /// Retain the checked receiver spans already read while a local's type was open, including its fixing write.
    pub(super) fn note_open_empty_collection_read(&mut self, span: Span) {
        if self.type_info.expressions.open_empty_collections.is_empty() {
            return;
        }
        let Some(identity) = self.type_info.references.resolved_identities.get(&span) else {
            return;
        };
        if let Some(binding) = self.type_info.expressions.open_empty_collections.get_mut(identity) {
            binding.reads.push(OpenEmptyCollectionRead {
                span,
                needs_member_types: true,
            });
        }
    }

    /// Builtin length and truth conversion observe the container without inspecting a member.
    pub(super) fn note_open_empty_collection_shape_read(&mut self, receiver: &Spanned<Expr>) {
        if self.type_info.expressions.open_empty_collections.is_empty() {
            return;
        }
        let span = unparenthesized(receiver).span;
        let Some(identity) = self.type_info.references.resolved_identities.get(&span) else {
            return;
        };
        if let Some(binding) = self.type_info.expressions.open_empty_collections.get_mut(identity)
            && let Some(read) = binding.reads.iter_mut().rfind(|read| read.span == span)
        {
            read.needs_member_types = false;
            binding.parentheses.extend(parenthesized_spans(receiver));
        }
    }

    /// A write fixes only the direct lexical receiver, with no transfer of constraints through aliases or projections.
    pub(in crate::typechecker) fn open_empty_collection_kind(
        &self,
        receiver: &Spanned<Expr>,
    ) -> Option<EmptyCollectionKind> {
        let open = &self.type_info.expressions.open_empty_collections;
        if open.is_empty() {
            return None;
        }
        let identity = self.type_info.resolved_identity(unparenthesized(receiver).span)?;
        open.get(identity).map(|binding| binding.kind)
    }

    /// Use the operands of a successfully selected builtin write as the type source for its lexical receiver.
    pub(super) fn infer_empty_collection_method_write(
        &mut self,
        receiver: &Spanned<Expr>,
        args: &[CallArg],
        span: Span,
    ) {
        let Some(kind) = self.open_empty_collection_kind(receiver) else {
            return;
        };
        let operation = self.type_info.resolved_builtin_method_call(span);
        match (kind, operation, args) {
            (
                EmptyCollectionKind::List,
                Some(BuiltinMethodId::List(ListMethodId::Append)),
                [CallArg::Positional(value)],
            ) => {
                if let Some(element) = self.body_ir_checked_value_type(value.span)
                    && self.empty_collection_member_is_fixed(element)
                {
                    self.close_empty_collection(receiver, list_ty(element.clone()));
                }
            }
            (EmptyCollectionKind::Set, Some(BuiltinMethodId::Set(SetMethodId::Add)), [CallArg::Positional(value)]) => {
                if let Some(element) = self.body_ir_checked_value_type(value.span)
                    && self.empty_collection_member_is_fixed(element)
                {
                    let element = element.clone();
                    self.refuse_unhashable_collection_member(HashedCollectionRole::SetElement, &element, value.span);
                    self.close_empty_collection(receiver, set_ty(element));
                }
            }
            (
                EmptyCollectionKind::Dict,
                Some(BuiltinMethodId::Dict(DictMethodId::Insert)),
                [CallArg::Positional(key), CallArg::Positional(value)],
            ) => {
                if let (Some(key_ty), Some(value_ty)) = (
                    self.body_ir_checked_value_type(key.span),
                    self.body_ir_checked_value_type(value.span),
                ) {
                    self.infer_empty_dictionary_write(receiver, key.span, key_ty.clone(), value_ty.clone());
                }
            }
            _ => {}
        }
    }

    /// Close a dictionary after checking the key and value of its first direct write.
    /// Both members must be fixed in this body, and the key must satisfy the ordinary hashing contract.
    pub(in crate::typechecker) fn infer_empty_dictionary_write(
        &mut self,
        receiver: &Spanned<Expr>,
        key_span: Span,
        key: ResolvedType,
        value: ResolvedType,
    ) -> bool {
        if !self.empty_collection_member_is_fixed(&key) || !self.empty_collection_member_is_fixed(&value) {
            return false;
        }
        self.refuse_unhashable_collection_member(HashedCollectionRole::DictKey, &key, key_span);
        self.close_empty_collection(receiver, dict_ty(key, value))
    }

    /// A tuple component can supply a dictionary slot's value type after the target key has been checked.
    pub(in crate::typechecker) fn infer_empty_dictionary_tuple_write(
        &mut self,
        target: &Spanned<Expr>,
        value: ResolvedType,
    ) {
        let Expr::Index(receiver, key) = &target.node else {
            return;
        };
        if self.open_empty_collection_kind(receiver) == Some(EmptyCollectionKind::Dict)
            && let Some(key_ty) = self.body_ir_checked_value_type(key.span).cloned()
            && self.infer_empty_dictionary_write(receiver, key.span, key_ty, value.clone())
        {
            self.record_closed_empty_collection_expression(target.span, &value);
        }
    }

    /// A member can use a declared type parameter, but cannot take its type from a hole or an expression that exits.
    fn empty_collection_member_is_fixed(&self, member: &ResolvedType) -> bool {
        !matches!(member, ResolvedType::Never) && self.value_type_is_closed(member, true)
    }

    /// Publish the closed type to the symbol and to every checked fact needed for its executable representation.
    /// Previously checked type-dependent uses still require an explicit annotation at the declaration.
    fn close_empty_collection(&mut self, receiver: &Spanned<Expr>, ty: ResolvedType) -> bool {
        let receiver_parentheses = parenthesized_spans(receiver);
        let receiver = unparenthesized(receiver);
        let Expr::Ident(name) = &receiver.node else {
            return false;
        };
        let Some(identity) = self.type_info.resolved_identity(receiver.span).cloned() else {
            return false;
        };
        let Some(symbol) = self.symbols.lookup(name).and_then(|id| self.symbols.get_mut(id)) else {
            return false;
        };
        let SymbolKind::Variable(info) = &mut symbol.kind else {
            return false;
        };
        let Some(binding) = self.type_info.expressions.open_empty_collections.remove(&identity) else {
            return false;
        };

        // ---- The declaration and its reads have one checked type ----
        info.ty = ty.clone();
        let earlier_use = binding
            .reads
            .iter()
            .filter(|read| read.needs_member_types && read.span != receiver.span)
            .map(|read| read.span)
            .chain(binding.first_write)
            .min_by_key(|span| (span.start, span.end));
        if let Some(use_span) = earlier_use {
            self.errors.push(empty_collection_error(
                binding.kind,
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
        self.record_closed_empty_collection_expression(binding.initializer, &ty);
        for span in binding.parentheses.into_iter().chain(receiver_parentheses) {
            self.record_closed_empty_collection_expression(span, &ty);
        }
        for read in binding.reads {
            self.record_closed_empty_collection_expression(read.span, &ty);
        }
        true
    }

    /// Keep a previously checked empty expression and its executable carrier in agreement with the settled type.
    fn record_closed_empty_collection_expression(&mut self, span: Span, ty: &ResolvedType) {
        self.record_expr_type(span, ty.clone());
        self.type_info.expressions.body_ir_expr_types.insert(span, ty.clone());
    }

    /// Refuse each still-open initializer at its own declaration before the general missing-type guard runs.
    pub(in crate::typechecker) fn refuse_open_empty_collections(&mut self) {
        let mut collections: Vec<_> = std::mem::take(&mut self.type_info.expressions.open_empty_collections)
            .into_iter()
            .collect();
        collections
            .sort_unstable_by_key(|(identity, _)| (identity.declaration_span.start, identity.declaration_span.end));
        self.errors.extend(collections.into_iter().map(|(identity, binding)| {
            empty_collection_error(
                binding.kind,
                &identity.declaration_name,
                identity.declaration_span,
                None,
            )
        }));
    }
}

/// Select the stable diagnostic for the declaration whose member types could not be established in source order.
fn empty_collection_error(kind: EmptyCollectionKind, name: &str, span: Span, first_use: Option<Span>) -> CompileError {
    match kind {
        EmptyCollectionKind::List => errors::empty_list_without_element_type(name, span, first_use),
        EmptyCollectionKind::Dict => errors::empty_dictionary_without_member_types(name, span, first_use),
        EmptyCollectionKind::Set => errors::empty_set_without_element_type(name, span, first_use),
    }
}

/// Lowering sees the inner span after unwrapping parentheses, while other checked facts retain the enclosing spans.
fn parenthesized_spans(mut expression: &Spanned<Expr>) -> impl Iterator<Item = Span> + '_ {
    std::iter::from_fn(move || {
        let Expr::Paren(inner) = &expression.node else {
            return None;
        };
        let span = expression.span;
        expression = inner;
        Some(span)
    })
}

/// Parentheses preserve the same initializer or receiver and confer no separate binding identity.
fn unparenthesized(mut expression: &Spanned<Expr>) -> &Spanned<Expr> {
    while let Expr::Paren(inner) = &expression.node {
        expression = inner;
    }
    expression
}
