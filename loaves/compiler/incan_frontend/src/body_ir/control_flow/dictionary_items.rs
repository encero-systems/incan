//! A loop over a builtin dictionary's `items()` that names the key and the value.
//!
//! `table.items()` is a list of copied key and value pairs. A `for key, value in table.items():` loop needs no such
//! list: it polls the dictionary's own keys and reads each value where it is stored, as a loop over `values()` does,
//! so it copies neither the key nor the value. A body that changes the value in place walks the dictionary
//! exclusively, and the change lands in the stored value.

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::dict_methods::DictMethodId;

use super::{BodyBuilder, CollectionTypeId, HirSourceSpan, IncanType, ast, bir, borrow_iterable_exclusively};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// The dictionary of a checked builtin `items()` call with no arguments, or none for any other expression; a
    /// user method named `items` keeps its own call.
    pub(super) fn dictionary_items_source<'expr>(
        &self,
        expr: &'expr ast::Spanned<ast::Expr>,
    ) -> Option<&'expr ast::Spanned<ast::Expr>> {
        if let ast::Expr::Paren(inner) = &expr.node {
            return self.dictionary_items_source(inner);
        }
        let ast::Expr::MethodCall(source, _, type_args, args) = &expr.node else {
            return None;
        };
        if !type_args.is_empty() || !args.is_empty() {
            return None;
        }
        if self.type_info.resolved_builtin_method_call(expr.span) != Some(BuiltinMethodId::Dict(DictMethodId::Items)) {
            return None;
        }
        self.resolve_ty(source.span)
            .collection_arguments(CollectionTypeId::Dict)?;
        Some(source)
    }

    /// Poll the dictionary's keys and bind the destructured pair's key to the polled key and its value to the stored
    /// value, as [`Self::lower_dictionary_values_iteration`] binds a value. The pattern's tuple is never built.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_dictionary_items_iteration(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        pattern_local: bir::LocalId,
        outer_scope: bir::ScopeId,
        loop_scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
        body_fn: impl FnOnce(&mut Self, bir::ScopeId, &mut Vec<bir::Statement>),
    ) {
        // ---- Original map storage, its polled key and the value stored for it ----
        let (key_ty, value_ty) = match self
            .resolve_ty(source.span)
            .collection_arguments(CollectionTypeId::Dict)
        {
            Some([key, value]) => (key.clone(), value.clone()),
            _ => (IncanType::Unknown, IncanType::Unknown),
        };
        let (iterator, initializer) = self.initialize_iteration_source(source, outer_scope, span, out);
        let pattern_span = self.locals[pattern_local.index()].span;
        let key = self.new_temp(key_ty.clone(), loop_scope, pattern_span);
        let value = self.new_temp(value_ty, loop_scope, pattern_span);
        let mut stored = bir::Place::from_local(iterator);
        stored
            .projection
            .push(bir::PlaceElem::Index(Box::new(self.temp_operand(key, &key_ty))));
        let mut stmts = vec![
            self.iteration_poll(iterator, key, span),
            bir::Statement {
                kind: bir::StatementKind::Assign {
                    place: bir::Place::from_local(value),
                    rvalue: bir::Rvalue::Use(bir::Operand::place(stored, bir::OwnershipFact::Borrow, false)),
                },
                span,
            },
        ];
        self.loop_break_targets.push(None);
        self.loop_scopes.push(loop_scope);
        self.loop_continue_actions.push(Vec::new());

        // ---- Checked pattern bindings and mutable value storage ----
        body_fn(self, loop_scope, &mut stmts);
        self.remap_enumerated_bindings(&mut stmts, pattern_local, key, value);
        poll_into_key_binding(&mut stmts, key);
        self.retain_in_place_iteration_bindings(&mut stmts, value);
        if self.body_changes_item_in_place(&stmts, value) {
            self.borrow_iteration_item(value, &mut out[initializer]);
            borrow_iterable_exclusively(&mut stmts[1]);
        }
        self.loop_break_targets.pop();
        self.loop_scopes.pop();
        self.loop_continue_actions.pop();
        out.push(bir::Statement {
            kind: bir::StatementKind::Loop {
                body: bir::Block {
                    scope: loop_scope,
                    stmts,
                },
            },
            span,
        });
    }
}

/// Poll each key straight into the loop's key binding instead of moving the polled key into it, so the loop's polled
/// key is the binding the body reads, and a body that only reads it is lent each key where it is stored. The poll is
/// the first statement and the stored value's read, by the polled key, the second.
fn poll_into_key_binding(stmts: &mut Vec<bir::Statement>, key: bir::LocalId) {
    let Some(position) = stmts.iter().position(|statement| {
        matches!(&statement.kind, bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } if place.projection.is_empty() && read.place == bir::Place::from_local(key))
    }) else {
        return;
    };
    let bir::StatementKind::Assign { place: binding, .. } = &stmts[position].kind else {
        return;
    };
    let binding = binding.clone();
    stmts.remove(position);
    if let bir::StatementKind::IterNext { destination, .. } = &mut stmts[0].kind {
        *destination = binding.clone();
    }
    if let bir::StatementKind::Assign {
        rvalue: bir::Rvalue::Use(bir::Operand::Place(stored)),
        ..
    } = &mut stmts[1].kind
        && let Some(bir::PlaceElem::Index(polled)) = stored.place.projection.first_mut()
        && let bir::Operand::Place(polled) = polled.as_mut()
    {
        polled.place = binding;
    }
}
