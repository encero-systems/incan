//! Call-site explicit generic arguments (`callee[T](...)`, `recv.m[U](...)`) — LSP helpers (RFC 054).

use tower_lsp::lsp_types::{CompletionItem, CompletionItemKind};

use incan_lang::lang::conventions;
use incan_lang::lang::types::{collections, numerics, stringlike};
use incan_syntax::ast::{
    CallArg, Condition, Declaration, Expr, MatchBody, Program, SliceExpr, Spanned, Statement, Type,
};

// ---- Bracket scan (works with nested generics, e.g. `f[Dict[str, int]](...)`) ----

fn find_enclosing_open_bracket(bytes: &[u8], scan_before: usize) -> Option<usize> {
    let mut i = scan_before.checked_sub(1)?;
    let mut depth = 0i32;
    loop {
        match bytes.get(i).copied() {
            Some(b']') => depth += 1,
            Some(b'[') => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            Some(_) => {}
            None => return None,
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn find_matching_close_bracket(bytes: &[u8], open_idx: usize) -> Option<usize> {
    let mut i = open_idx + 1;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => depth += 1,
            b']' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Outermost `[`…`]` around `offset` whose closing `]` is immediately followed by `(` (call-site type list).
fn outer_call_site_type_brackets(source: &str, offset: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    // Search only strictly to the left of this byte index (so we can skip a rejected `[` pair).
    let mut scan_before = offset.min(bytes.len());
    loop {
        let open = find_enclosing_open_bracket(bytes, scan_before)?;
        let close = find_matching_close_bracket(bytes, open)?;
        let tail = source.get(close + 1..).unwrap_or("").trim_start();
        if tail.starts_with('(') {
            return Some((open, close));
        }
        if open == 0 {
            return None;
        }
        scan_before = open;
    }
}

/// `true` when `offset` is strictly inside the `[` … `]` of a call-site type argument list.
pub(crate) fn offset_in_call_site_type_argument_list(source: &str, offset: usize) -> bool {
    let Some((open, close)) = outer_call_site_type_brackets(source, offset) else {
        return false;
    };
    open < offset && offset < close
}

/// Check whether the expression before the bracket is bound as a value in the editor's checked document.
/// Syntax alone only establishes the candidates and cannot select type completion for an indexed value.
pub(crate) fn checked_index_at_offset(
    program: &Program,
    occurrences: &[incan_syntax::editor_document::Occurrence],
    offset: usize,
) -> bool {
    use incan_semantics_core::SemanticSourceTargetKind::{Const, Field, Local, Parameter, Property, Static};

    incan_syntax::ast_walk::any_expr_in_program(program, |expr| {
        let Expr::Call(callee, types, _) = expr else {
            return false;
        };
        let Some((subscript, base)) = callee.bracket_callee() else {
            return false;
        };
        base.span.end < offset
            && offset < subscript.span.end
            && (types.is_empty()
                || occurrences.iter().any(|occurrence| {
                    occurrence.priority == 0
                        && occurrence.span.start >= base.span.start
                        && occurrence.span.end == base.span.end
                        && occurrence.span.expansion == base.span.expansion
                        && matches!(
                            occurrence.identity.kind,
                            Const | Field | Local | Parameter | Property | Static
                        )
                }))
    })
}

// ---- Innermost [`Spanned<Type>`] under cursor inside a call ----

/// Return the smallest parsed type node that contains `offset`.
pub(crate) fn innermost_type_node_at_offset(ty: &Spanned<Type>, offset: usize) -> Option<&Spanned<Type>> {
    if offset < ty.span.start || offset >= ty.span.end {
        return None;
    }
    match &ty.node {
        Type::Generic(_, args) | Type::DottedGeneric(_, args) | Type::Tuple(args) => {
            for a in args {
                if let Some(hit) = innermost_type_node_at_offset(a, offset) {
                    return Some(hit);
                }
            }
            Some(ty)
        }
        Type::Function(params, ret) => {
            for p in params {
                if let Some(hit) = innermost_type_node_at_offset(p, offset) {
                    return Some(hit);
                }
            }
            if let Some(hit) = innermost_call_site_type_in_type(ret, offset) {
                return Some(hit);
            }
            Some(ty)
        }
        Type::SignatureParameter(parameter) => innermost_type_node_at_offset(&parameter.ty, offset).or(Some(ty)),
        Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
            innermost_call_site_type_in_type(inner, offset).or(Some(ty))
        }
        Type::Qualified(_)
        | Type::Dotted(_)
        | Type::Simple(_)
        | Type::ConstrainedPrimitive(_, _)
        | Type::IntLiteral(_)
        | Type::Unit
        | Type::SelfType
        | Type::Infer => Some(ty),
    }
}

fn innermost_call_site_type_in_type(ty: &Spanned<Type>, offset: usize) -> Option<&Spanned<Type>> {
    innermost_type_node_at_offset(ty, offset)
}

fn scan_types_in_call(type_args: &[Spanned<Type>], offset: usize) -> Option<&Spanned<Type>> {
    for t in type_args {
        if let Some(hit) = innermost_type_node_at_offset(t, offset) {
            return Some(hit);
        }
    }
    None
}

/// Scan call arguments for LSP call-site type argument hints.
fn scan_call_args(args: &[CallArg], offset: usize) -> Option<&Spanned<Type>> {
    for a in args {
        match a {
            CallArg::Positional(e)
            | CallArg::Named(_, e)
            | CallArg::PositionalUnpack(e)
            | CallArg::KeywordUnpack(e) => {
                if let Some(hit) = call_site_type_in_expr(e, offset) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

/// Find the call-site type argument node at a byte offset within an expression tree.
fn call_site_type_in_expr(expr: &Spanned<Expr>, offset: usize) -> Option<&Spanned<Type>> {
    match &expr.node {
        Expr::Call(callee, type_args, args) => {
            if let Some(hit) = scan_types_in_call(type_args, offset) {
                return Some(hit);
            }
            if let Some(hit) = call_site_type_in_expr(callee, offset) {
                return Some(hit);
            }
            scan_call_args(args, offset)
        }
        Expr::MethodCall(base, _, type_args, args) => {
            if let Some(hit) = scan_types_in_call(type_args, offset) {
                return Some(hit);
            }
            if let Some(hit) = call_site_type_in_expr(base, offset) {
                return Some(hit);
            }
            scan_call_args(args, offset)
        }
        Expr::Binary(a, _, b) => call_site_type_in_expr(a, offset).or_else(|| call_site_type_in_expr(b, offset)),
        Expr::Unary(_, a) => call_site_type_in_expr(a, offset),
        Expr::Index(a, i) => call_site_type_in_expr(a, offset).or_else(|| call_site_type_in_expr(i, offset)),
        Expr::Slice(a, s) => call_site_type_in_expr(a, offset).or_else(|| slice_expr_call_site_types(s, offset)),
        Expr::Field(a, _) => call_site_type_in_expr(a, offset),
        Expr::Try(a) => call_site_type_in_expr(a, offset),
        Expr::Match(scr, arms) => {
            call_site_type_in_expr(scr, offset).or_else(|| call_site_type_in_match_arms(arms, offset))
        }
        Expr::If(boxed) => {
            if let Some(hit) = call_site_type_in_expr(&boxed.condition, offset) {
                return Some(hit);
            }
            if let Some(hit) = call_site_types_in_stmts(&boxed.then_body, offset) {
                return Some(hit);
            }
            if let Some(else_body) = &boxed.else_body {
                return call_site_types_in_stmts(else_body, offset);
            }
            None
        }
        Expr::Loop(loop_expr) => call_site_types_in_stmts(&loop_expr.body, offset),
        Expr::ForwardingSuite(suite) => call_site_types_in_stmts(&suite.body, offset),
        Expr::Generator(generator) => call_site_type_in_expr(&generator.expr, offset).or_else(|| {
            generator.clauses.iter().find_map(|clause| match clause {
                incan_syntax::ast::ComprehensionClause::For { iter, .. } => call_site_type_in_expr(iter, offset),
                incan_syntax::ast::ComprehensionClause::If(condition) => call_site_type_in_expr(condition, offset),
            })
        }),
        Expr::ListComp(boxed) => call_site_type_in_expr(&boxed.expr, offset)
            .or_else(|| call_site_type_in_expr(&boxed.iter, offset))
            .or_else(|| boxed.filter.as_ref().and_then(|e| call_site_type_in_expr(e, offset))),
        Expr::DictComp(boxed) => call_site_type_in_expr(&boxed.key, offset)
            .or_else(|| call_site_type_in_expr(&boxed.value, offset))
            .or_else(|| call_site_type_in_expr(&boxed.iter, offset))
            .or_else(|| boxed.filter.as_ref().and_then(|e| call_site_type_in_expr(e, offset))),
        Expr::Closure(_, body) => call_site_type_in_expr(body, offset),
        Expr::Tuple(items) | Expr::Set(items) => items.iter().find_map(|e| call_site_type_in_expr(e, offset)),
        Expr::List(entries) => entries.iter().find_map(|entry| match entry {
            incan_syntax::ast::ListEntry::Element(value) | incan_syntax::ast::ListEntry::Spread(value) => {
                call_site_type_in_expr(value, offset)
            }
        }),
        Expr::Dict(pairs) => pairs.iter().find_map(|entry| match entry {
            incan_syntax::ast::DictEntry::Pair(k, v) => {
                call_site_type_in_expr(k, offset).or_else(|| call_site_type_in_expr(v, offset))
            }
            incan_syntax::ast::DictEntry::Spread(value) => call_site_type_in_expr(value, offset),
        }),
        Expr::Partial(partial) => {
            if let Some(hit) = call_site_type_in_expr(&partial.target, offset) {
                return Some(hit);
            }
            if let Some(hit) = scan_types_in_call(&partial.type_args, offset) {
                return Some(hit);
            }
            partial
                .args
                .iter()
                .find_map(|arg| call_site_type_in_expr(&arg.value, offset))
        }
        Expr::Paren(inner) | Expr::BracketCallee(inner) => call_site_type_in_expr(inner, offset),
        Expr::Constructor(_, args) => scan_call_args(args, offset),
        Expr::FString(parts) => parts.iter().find_map(|p| {
            if let incan_syntax::ast::FStringPart::Expr { expr, .. } = p {
                call_site_type_in_expr(expr, offset)
            } else {
                None
            }
        }),
        Expr::Yield(Some(inner)) => call_site_type_in_expr(inner, offset),
        Expr::Yield(None) => None,
        Expr::Range { start, end, .. } => {
            call_site_type_in_expr(start, offset).or_else(|| call_site_type_in_expr(end, offset))
        }
        Expr::Surface(boxed) => call_site_type_in_surface(&boxed.payload, offset),
        Expr::VocabBlock(block) => block
            .header_args
            .iter()
            .find_map(|arg| call_site_type_in_expr(arg, offset))
            .or_else(|| call_site_types_in_stmts(&block.body, offset)),
        // A fragment's expression holes are ordinary Incan (RFC 081), so a call written inside one carries its
        // explicit type arguments the same way it would anywhere else.
        Expr::Embedded(fragment) => fragment
            .holes()
            .into_iter()
            .find_map(|hole| call_site_type_in_expr(hole, offset)),
        Expr::Ident(_) | Expr::Literal(_) | Expr::SelfExpr => None,
    }
}

/// Search each match guard before its expression or statement body, keeping the first parsed type under the cursor.
fn call_site_type_in_match_arms(
    arms: &[Spanned<incan_syntax::ast::MatchArm>],
    offset: usize,
) -> Option<&Spanned<Type>> {
    arms.iter().find_map(|arm| {
        arm.node
            .guard
            .as_ref()
            .and_then(|guard| call_site_type_in_expr(guard, offset))
            .or_else(|| match &arm.node.body {
                MatchBody::Expr(expr) => call_site_type_in_expr(expr, offset),
                MatchBody::Block(statements) => call_site_types_in_stmts(statements, offset),
            })
    })
}

/// Follow ordinary expressions inside authored surface payloads. Awaitables precede race bodies, and scoped call
/// arguments use the same unpack-aware traversal as ordinary calls.
fn call_site_type_in_surface(payload: &incan_syntax::ast::SurfaceExprPayload, offset: usize) -> Option<&Spanned<Type>> {
    match payload {
        incan_syntax::ast::SurfaceExprPayload::PrefixUnary(inner) => call_site_type_in_expr(inner, offset),
        incan_syntax::ast::SurfaceExprPayload::RaceFor(race) => race.arms.iter().find_map(|arm| {
            call_site_type_in_expr(&arm.awaitable, offset).or_else(|| match &arm.body {
                incan_syntax::ast::RaceForBody::Expr(expr) => call_site_type_in_expr(expr, offset),
                incan_syntax::ast::RaceForBody::Block(statements) => call_site_types_in_stmts(statements, offset),
            })
        }),
        incan_syntax::ast::SurfaceExprPayload::LeadingDotPath { .. } => None,
        incan_syntax::ast::SurfaceExprPayload::ScopedGlyph { left, right, .. } => {
            call_site_type_in_expr(left, offset).or_else(|| call_site_type_in_expr(right, offset))
        }
        incan_syntax::ast::SurfaceExprPayload::ScopedSymbolCall { args, .. } => scan_call_args(args, offset),
    }
}

/// Search optional slice bounds in source order after the caller has searched its base expression.
fn slice_expr_call_site_types(s: &SliceExpr, offset: usize) -> Option<&Spanned<Type>> {
    s.start
        .as_ref()
        .and_then(|b| call_site_type_in_expr(b, offset))
        .or_else(|| s.end.as_ref().and_then(|b| call_site_type_in_expr(b, offset)))
        .or_else(|| s.step.as_ref().and_then(|b| call_site_type_in_expr(b, offset)))
}

fn call_site_types_in_stmts(stmts: &[Spanned<Statement>], offset: usize) -> Option<&Spanned<Type>> {
    for s in stmts {
        if let Some(hit) = call_site_type_in_stmt(&s.node, offset) {
            return Some(hit);
        }
    }
    None
}

/// Find call-site type argument opportunities inside a statement.
fn call_site_type_in_stmt(stmt: &Statement, offset: usize) -> Option<&Spanned<Type>> {
    match stmt {
        Statement::Assignment(a) => call_site_type_in_expr(&a.value, offset),
        Statement::FieldAssignment(f) => {
            call_site_type_in_expr(&f.object, offset).or_else(|| call_site_type_in_expr(&f.value, offset))
        }
        Statement::IndexAssignment(i) => call_site_type_in_expr(&i.object, offset)
            .or_else(|| call_site_type_in_expr(&i.index, offset))
            .or_else(|| call_site_type_in_expr(&i.value, offset)),
        Statement::Return(Some(e)) => call_site_type_in_expr(e, offset),
        Statement::Return(None) => None,
        Statement::If(i) => call_site_type_in_condition(&i.condition, offset)
            .or_else(|| call_site_types_in_stmts(&i.then_body, offset))
            .or_else(|| {
                i.elif_branches.iter().find_map(|(c, b)| {
                    call_site_type_in_condition(c, offset).or_else(|| call_site_types_in_stmts(b, offset))
                })
            })
            .or_else(|| i.else_body.as_ref().and_then(|b| call_site_types_in_stmts(b, offset))),
        Statement::Loop(l) => call_site_types_in_stmts(&l.body, offset),
        Statement::While(w) => {
            call_site_type_in_condition(&w.condition, offset).or_else(|| call_site_types_in_stmts(&w.body, offset))
        }
        Statement::For(f) => {
            call_site_type_in_expr(&f.iter, offset).or_else(|| call_site_types_in_stmts(&f.body, offset))
        }
        Statement::Unsafe(unsafe_stmt) => call_site_types_in_stmts(&unsafe_stmt.body, offset),
        Statement::Expr(e) => call_site_type_in_expr(e, offset),
        Statement::CompoundAssignment(c) => call_site_type_in_expr(&c.value, offset),
        Statement::TupleUnpack(t) => call_site_type_in_expr(&t.value, offset),
        Statement::TupleAssign(t) => t
            .targets
            .iter()
            .find_map(|e| call_site_type_in_expr(e, offset))
            .or_else(|| call_site_type_in_expr(&t.value, offset)),
        Statement::ChainedAssignment(c) => call_site_type_in_expr(&c.value, offset),
        Statement::VocabExpressionItem(item) => call_site_type_in_expr(&item.expr, offset).or_else(|| {
            item.modifiers
                .iter()
                .find_map(|modifier| call_site_type_in_expr(&modifier.value, offset))
        }),
        Statement::Assert(assert_stmt) => call_site_type_in_assert_stmt(assert_stmt, offset),
        Statement::Surface(s) => match &s.payload {
            incan_syntax::ast::SurfaceStmtPayload::KeywordArgs(exprs) => {
                exprs.iter().find_map(|e| call_site_type_in_expr(e, offset))
            }
        },
        Statement::Break(Some(value)) => call_site_type_in_expr(value, offset),
        Statement::Pass | Statement::Break(None) | Statement::Continue => None,
        Statement::VocabBlock(_) => None,
    }
}

/// Find call-site type argument opportunities inside an assert statement.
fn call_site_type_in_assert_stmt(assert_stmt: &incan_syntax::ast::AssertStmt, offset: usize) -> Option<&Spanned<Type>> {
    let core_hit = match &assert_stmt.kind {
        incan_syntax::ast::AssertKind::Condition(condition) => call_site_type_in_expr(condition, offset),
        incan_syntax::ast::AssertKind::IsPattern { value, .. } => call_site_type_in_expr(value, offset),
        incan_syntax::ast::AssertKind::Raises { call, error_type } => call_site_type_in_expr(call, offset)
            .or_else(|| (error_type.span.start <= offset && offset <= error_type.span.end).then_some(error_type)),
    };
    core_hit.or_else(|| {
        assert_stmt
            .message
            .as_ref()
            .and_then(|message| call_site_type_in_expr(message, offset))
    })
}

/// Search a control-flow condition for explicit call-site type arguments at the requested offset.
///
/// Let-pattern conditions only expose type arguments from the scrutinee expression; pattern nodes themselves do not
/// currently carry call-site type argument syntax.
fn call_site_type_in_condition(condition: &Condition, offset: usize) -> Option<&Spanned<Type>> {
    match condition {
        Condition::Expr(expr) => call_site_type_in_expr(expr, offset),
        Condition::Let { value, .. } => call_site_type_in_expr(value, offset),
    }
}

fn call_site_type_in_declaration(decl: &Declaration, offset: usize) -> Option<&Spanned<Type>> {
    match decl {
        Declaration::Function(f) => call_site_types_in_stmts(&f.body, offset),
        Declaration::Const(c) => call_site_type_in_expr(&c.value, offset),
        Declaration::Static(s) => call_site_type_in_expr(&s.value, offset),
        Declaration::Model(m) => {
            for field in &m.fields {
                if let Some(def) = &field.node.default
                    && let Some(hit) = call_site_type_in_expr(def, offset)
                {
                    return Some(hit);
                }
            }
            for meth in &m.methods {
                if let Some(body) = &meth.node.body
                    && let Some(hit) = call_site_types_in_stmts(body, offset)
                {
                    return Some(hit);
                }
            }
            None
        }
        Declaration::Class(c) => {
            for field in &c.fields {
                if let Some(def) = &field.node.default
                    && let Some(hit) = call_site_type_in_expr(def, offset)
                {
                    return Some(hit);
                }
            }
            for meth in &c.methods {
                if let Some(body) = &meth.node.body
                    && let Some(hit) = call_site_types_in_stmts(body, offset)
                {
                    return Some(hit);
                }
            }
            None
        }
        Declaration::Trait(t) => {
            for meth in &t.methods {
                if let Some(body) = &meth.node.body
                    && let Some(hit) = call_site_types_in_stmts(body, offset)
                {
                    return Some(hit);
                }
            }
            None
        }
        Declaration::Newtype(n) => {
            for rb in &n.rebindings {
                if let Some(hit) = call_site_type_in_expr(&rb.node.target, offset) {
                    return Some(hit);
                }
            }
            for edge in &n.interop_edges {
                if let Some(hit) = call_site_type_in_expr(&edge.node.adapter, offset) {
                    return Some(hit);
                }
            }
            for meth in &n.methods {
                if let Some(body) = &meth.node.body
                    && let Some(hit) = call_site_types_in_stmts(body, offset)
                {
                    return Some(hit);
                }
            }
            None
        }
        _ => None,
    }
}

/// Deepest [`Type`] AST node inside an explicit call-site `[...]` that contains `offset`.
pub(crate) fn call_site_innermost_type_at_offset(program: &Program, offset: usize) -> Option<&Spanned<Type>> {
    for decl in &program.declarations {
        if let Some(hit) = call_site_type_in_declaration(&decl.node, offset) {
            return Some(hit);
        }
    }
    None
}

// ---- Completions (type-oriented list) ----

/// Retain the first completion for each label, preserving registry and source declaration insertion order.
fn push(items: &mut Vec<CompletionItem>, seen: &mut std::collections::HashSet<String>, item: CompletionItem) {
    if seen.insert(item.label.clone()) {
        items.push(item);
    }
}

/// Completions appropriate inside `callee[|](...)`: `_`, builtins, collections, and local type declarations.
pub(crate) fn call_site_type_argument_completion_items(ast: Option<&Program>) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();

    push(
        &mut items,
        &mut seen,
        CompletionItem {
            label: "_".to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("Infer this type parameter from value arguments (RFC 054)".to_string()),
            sort_text: Some("0__".to_string()),
            ..Default::default()
        },
    );

    push(
        &mut items,
        &mut seen,
        CompletionItem {
            label: "Self".to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("Receiver type in trait/impl method context".to_string()),
            sort_text: Some("0_Self".to_string()),
            ..Default::default()
        },
    );

    for t in numerics::NUMERIC_TYPES {
        push_registry_type_completions(
            &mut items,
            &mut seen,
            t.canonical,
            t.aliases,
            t.description,
            CompletionItemKind::TYPE_PARAMETER,
        );
    }

    for t in stringlike::STRING_LIKE_TYPES {
        push_registry_type_completions(
            &mut items,
            &mut seen,
            t.canonical,
            t.aliases,
            t.description,
            CompletionItemKind::TYPE_PARAMETER,
        );
    }

    for info in collections::COLLECTION_TYPES {
        push_registry_type_completions(
            &mut items,
            &mut seen,
            info.canonical,
            info.aliases,
            info.description,
            CompletionItemKind::CLASS,
        );
    }

    for mode in incan_lang::lang::types::ownership::OWNERSHIP_MODES {
        push_registry_type_completions(
            &mut items,
            &mut seen,
            mode.as_str(),
            &[],
            mode.description(),
            CompletionItemKind::CLASS,
        );
    }

    for name in [conventions::UNIT_TYPE_NAME, conventions::NONE_TYPE_NAME] {
        push(
            &mut items,
            &mut seen,
            CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::TYPE_PARAMETER),
                detail: Some("Builtin type".to_string()),
                sort_text: Some(format!("1_{}", name)),
                ..Default::default()
            },
        );
    }

    if let Some(program) = ast {
        push_local_type_completions(program, &mut items, &mut seen);
    }

    items
}

/// Publish one registry spelling and its aliases through the shared first-label-wins rule. Canonical and alias sort
/// prefixes and completion kinds remain those selected by the owning numeric, string or collection registry.
fn push_registry_type_completions(
    items: &mut Vec<CompletionItem>,
    seen: &mut std::collections::HashSet<String>,
    canonical: &str,
    aliases: &[&str],
    description: &str,
    kind: CompletionItemKind,
) {
    push(
        items,
        seen,
        CompletionItem {
            label: canonical.to_string(),
            kind: Some(kind),
            detail: Some(description.to_string()),
            sort_text: Some(format!("1_{canonical}")),
            ..Default::default()
        },
    );
    for alias in aliases {
        push(
            items,
            seen,
            CompletionItem {
                label: (*alias).to_string(),
                kind: Some(kind),
                detail: Some(format!("alias of {canonical}")),
                sort_text: Some(format!("2_{alias}")),
                ..Default::default()
            },
        );
    }
}

/// Add local type declarations in source order after builtins, retaining their existing labels, declaration details
/// and sorting prefixes. Other declaration kinds contribute no call-site type completion.
fn push_local_type_completions(
    program: &Program,
    items: &mut Vec<CompletionItem>,
    seen: &mut std::collections::HashSet<String>,
) {
    for declaration in &program.declarations {
        let (name, kind, description) = match &declaration.node {
            Declaration::Model(value) => (&value.name, CompletionItemKind::STRUCT, "model"),
            Declaration::Class(value) => (&value.name, CompletionItemKind::CLASS, "class"),
            Declaration::Trait(value) => (&value.name, CompletionItemKind::INTERFACE, "trait"),
            Declaration::Enum(value) => (&value.name, CompletionItemKind::ENUM, "enum"),
            Declaration::TypeAlias(value) => (&value.name, CompletionItemKind::TYPE_PARAMETER, "type alias"),
            Declaration::Newtype(value) => (
                &value.name,
                CompletionItemKind::STRUCT,
                if value.is_rusttype { "rusttype" } else { "newtype" },
            ),
            _ => continue,
        };
        push(
            items,
            seen,
            CompletionItem {
                label: name.clone(),
                kind: Some(kind),
                detail: Some(format!("{description} {name}")),
                sort_text: Some(format!("0_{name}")),
                ..Default::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Type, call_site_innermost_type_at_offset, offset_in_call_site_type_argument_list, outer_call_site_type_brackets,
    };
    use incan_syntax::{lexer, parser};

    #[test]
    fn detects_call_site_brackets_with_nested_generics() -> Result<(), &'static str> {
        let s = "f[Dict[str, int]](x)";
        // Byte offset inside `int` in nested generics (avoids unwrap on `find`)
        let off = 13;
        if !offset_in_call_site_type_argument_list(s, off) {
            return Err("expected offset inside call-site type argument list");
        }
        let (o, c) = outer_call_site_type_brackets(s, off).ok_or("expected outer call-site type brackets")?;
        assert_eq!(&s[o..=c], "[Dict[str, int]]");
        Ok(())
    }

    #[test]
    fn index_expression_is_not_call_site_type_list() {
        let s = "arr[0]";
        assert!(!offset_in_call_site_type_argument_list(s, 4));
    }

    #[test]
    fn incomplete_call_site_without_paren_after_bracket_is_not_inside_type_list() {
        let s = "id[int]";
        // Byte offset inside `int`; no `(` after `]` so this is not a call-site type-arg list
        let off = 4;
        assert!(!offset_in_call_site_type_argument_list(s, off));
    }

    #[test]
    fn finds_innermost_dotted_type_inside_call_site_argument() -> Result<(), String> {
        let source = "def consume[T](value: T) -> T:\n    return value\n\ndef main(value: int) -> int:\n    return consume[c.ConstPtr[c.i32]](value)\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("lexer failed: {errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("parser failed: {errors:?}"))?;
        let offset = source
            .find("c.i32")
            .map(|start| start + 2)
            .ok_or_else(|| "expected dotted type in fixture".to_string())?;
        let ty = call_site_innermost_type_at_offset(&program, offset)
            .ok_or_else(|| "expected dotted type under cursor".to_string())?;

        assert!(matches!(&ty.node, Type::Dotted(segments) if segments == &["c", "i32"]));
        Ok(())
    }
}
