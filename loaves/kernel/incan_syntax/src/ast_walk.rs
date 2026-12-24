//! Shared expression traversal over the frontend AST.
//!
//! This module is the canonical place to recurse through expression-bearing AST slots. Callers provide a predicate and
//! receive `true` on the first match.
//!
//! ## Traversal semantics
//! - Source-order traversal.
//! - Deterministic behavior (same AST + predicate => same visit order/result).
//! - Short-circuit evaluation: traversal stops at the first `true`.
//!
//! ## Coverage contract
//! The traversal visits expression slots in declarations, statements, and expressions, including:
//! - declaration values/defaults (`const`/`static`, field defaults, parameter defaults)
//! - decorator args (positional and expression-valued named args)
//! - method bodies and partial application presets
//! - vocabulary block headers, signature defaults, and bodies
//! - control-flow conditions and bodies (`if`/`elif`/`else`, `while`, `for`)
//! - assignment RHS and lvalue expressions where applicable (for example tuple/index/field forms)
//! - call/constructor args, match guards and bodies, comprehensions, and f-string interpolations
//! - newtype rebinding/interop adapter expressions
//!
//! ## Non-goals
//! - type traversal (for example type annotations and type arguments)
//! - pattern traversal
//! - import-path traversal

use crate::ast::{
    AssertKind, CallArg, ComprehensionClause, Condition, Declaration, DecoratorArg, DecoratorArgValue, DictEntry, Expr,
    ImportKind, ListEntry, MatchArm, MatchBody, MethodDecl, MethodPartialDecl, PartialArg, Program, RaceForBody, Span,
    Spanned, Statement, SurfaceExprPayload, VocabBlockStmt,
};

/// Returns `true` if any expression in `program` satisfies `pred`.
///
/// This entry point walks expression-bearing declaration content and then descends into contained statement/expression
/// trees using the same ordering and early-exit semantics documented at the module level.
pub fn any_expr_in_program<F>(program: &Program, mut pred: F) -> bool
where
    F: FnMut(&Expr) -> bool,
{
    let mut visit = |expr: &Expr, _: Option<Span>| pred(expr);
    program
        .declarations
        .iter()
        .any(|decl| declaration_has_expr(decl, &mut visit))
}

/// Visit expressions with their exact source spans, using the same scope and ordering as the program walk.
pub fn any_spanned_expr_in_program<F>(program: &Program, mut pred: F) -> bool
where
    F: FnMut(&Expr, Span) -> bool,
{
    program
        .declarations
        .iter()
        .any(|decl| declaration_has_expr(decl, &mut |expr, span| span.is_some_and(|span| pred(expr, span))))
}

/// Visit one already parsed declaration with the same expression coverage and ordering as a program walk. Signature
/// influence producers use this boundary to retain one source contribution without cloning or reparsing its owner.
pub fn any_expr_in_declaration<F>(declaration: &Spanned<Declaration>, mut pred: F) -> bool
where
    F: FnMut(&Expr) -> bool,
{
    declaration_has_expr(declaration, &mut |expr, _| pred(expr))
}

/// Returns `true` if any expression reachable from `body` satisfies `pred`.
///
/// Use this when a caller already has a statement slice (for example function/method bodies) and does not need to walk
/// top-level declarations.
pub fn any_expr_in_body<F>(body: &[Spanned<Statement>], mut pred: F) -> bool
where
    F: FnMut(&Expr) -> bool,
{
    any_expr_in_body_impl(body, &mut |expr, _| pred(expr))
}

/// Returns `true` if `expr` or any expression nested in it satisfies `pred`.
///
/// Use this when a caller already holds one expression slot, such as a parameter default or a match arm's `=> expr`
/// body or guard, and needs no statement or declaration traversal around it.
pub fn any_expr_in_expr<F>(expr: &Expr, mut pred: F) -> bool
where
    F: FnMut(&Expr) -> bool,
{
    expr_has(expr, None, &mut |expr, _| pred(expr))
}

/// Visit one expression and its evaluated syntax slots with exact checked source spans.
pub fn any_spanned_expr_in_expr<F>(expr: &Spanned<Expr>, mut pred: F) -> bool
where
    F: FnMut(&Expr, Span) -> bool,
{
    spanned_expr_has(expr, &mut |expr, span| span.is_some_and(|span| pred(expr, span)))
}

/// Returns `true` if the expression of an `if` or `while` condition, or any expression nested in it, satisfies
/// `pred`.
///
/// Use this when a caller walks statements itself and needs a condition's expressions without the body it guards.
pub fn any_expr_in_condition<F>(condition: &Condition, mut pred: F) -> bool
where
    F: FnMut(&Expr) -> bool,
{
    condition_has_expr(condition, &mut |expr, _| pred(expr))
}

/// Find an expression in a statement body using its exact checked source span.
pub fn any_spanned_expr_in_body<F>(body: &[Spanned<Statement>], mut pred: F) -> bool
where
    F: FnMut(&Expr, Span) -> bool,
{
    any_expr_in_body_impl(body, &mut |expr, span| span.is_some_and(|span| pred(expr, span)))
}

/// Checks whether a top-level declaration contains any matching expression.
///
/// This helper is responsible for declaration-specific expression slots (for example defaults, decorators, and
/// method/function bodies).
fn declaration_has_expr<F>(decl: &Spanned<Declaration>, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    match &decl.node {
        Declaration::Import(_)
        | Declaration::Alias(_)
        | Declaration::TypeAlias(_)
        | Declaration::Capability(_)
        | Declaration::Docstring(_) => false,
        Declaration::Partial(partial) => partial_args_have_expr(&partial.args, pred),
        Declaration::VocabBlock(block) => vocab_block_has_expr(block, pred),
        Declaration::Const(c) => spanned_expr_has(&c.value, pred),
        Declaration::Static(s) => spanned_expr_has(&s.value, pred),
        Declaration::Model(m) => {
            decorators_have_expr(&m.decorators, pred)
                || m.fields.iter().any(|field| {
                    field
                        .node
                        .default
                        .as_ref()
                        .is_some_and(|value| spanned_expr_has(&value, pred))
                })
                || methods_have_expr(&m.methods, &m.method_partials, pred)
        }
        Declaration::Class(c) => {
            decorators_have_expr(&c.decorators, pred)
                || c.fields.iter().any(|field| {
                    field
                        .node
                        .default
                        .as_ref()
                        .is_some_and(|value| spanned_expr_has(&value, pred))
                })
                || methods_have_expr(&c.methods, &c.method_partials, pred)
        }
        Declaration::Trait(t) => {
            decorators_have_expr(&t.decorators, pred) || methods_have_expr(&t.methods, &t.method_partials, pred)
        }
        Declaration::Newtype(n) => {
            decorators_have_expr(&n.decorators, pred)
                || n.rebindings
                    .iter()
                    .any(|rebinding| spanned_expr_has(&rebinding.node.target, pred))
                || n.interop_edges
                    .iter()
                    .any(|edge| spanned_expr_has(&edge.node.adapter, pred))
                || methods_have_expr(&n.methods, &n.method_partials, pred)
        }
        Declaration::Enum(e) => decorators_have_expr(&e.decorators, pred) || methods_have_expr(&e.methods, &[], pred),
        Declaration::Function(f) => {
            decorators_have_expr(&f.decorators, pred)
                || params_have_expr(&f.params, pred)
                || any_expr_in_body_impl(&f.body, pred)
        }
        Declaration::TestModule(test_module) => test_module.body.iter().any(|decl| declaration_has_expr(decl, pred)),
    }
}

/// Visit method declarations and partial presets in their authored order, without collecting a joint roster.
fn methods_have_expr<F>(methods: &[Spanned<MethodDecl>], partials: &[Spanned<MethodPartialDecl>], pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    let mut partials = partials.iter().peekable();
    for method in methods {
        while partials
            .peek()
            .is_some_and(|partial| partial.span.start < method.span.start)
        {
            if partials
                .next()
                .is_some_and(|partial| partial_args_have_expr(&partial.node.args, pred))
            {
                return true;
            }
        }
        if method_has_expr(&method.node, pred) {
            return true;
        }
    }
    partials.any(|partial| partial_args_have_expr(&partial.node.args, pred))
}

/// Visit each partial application's preset expressions in argument order.
fn partial_args_have_expr<F>(args: &[PartialArg], pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    args.iter().any(|arg| spanned_expr_has(&arg.value, pred))
}

/// Visit the expression-bearing prefix and body of any vocabulary block, regardless of its AST placement.
fn vocab_block_has_expr<F>(block: &VocabBlockStmt, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    decorators_have_expr(&block.decorators, pred)
        || block
            .signature_head
            .as_ref()
            .is_some_and(|head| params_have_expr(&head.parameters, pred))
        || block.header_args.iter().any(|arg| spanned_expr_has(arg, pred))
        || any_expr_in_body_impl(&block.body, pred)
}

/// Checks whether a method declaration contains any matching expression.
///
/// Abstract methods (`body: None`) only contribute via decorators/parameter defaults.
fn method_has_expr<F>(method: &crate::ast::MethodDecl, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    decorators_have_expr(&method.decorators, pred)
        || params_have_expr(&method.params, pred)
        || method
            .body
            .as_ref()
            .is_some_and(|body| any_expr_in_body_impl(body, pred))
}

/// Checks parameter default expressions for a match.
fn params_have_expr<F>(params: &[Spanned<crate::ast::Param>], pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    params.iter().any(|param| {
        param
            .node
            .default
            .as_ref()
            .is_some_and(|value| spanned_expr_has(&value, pred))
    })
}

/// Checks decorator argument expressions for a match.
///
/// Type-valued named decorator args are intentionally excluded.
fn decorators_have_expr<F>(decorators: &[Spanned<crate::ast::Decorator>], pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    decorators.iter().any(|decorator| {
        decorator.node.args.iter().any(|arg| match arg {
            DecoratorArg::Positional(value) => spanned_expr_has(&value, pred),
            DecoratorArg::Named(_, value) => match value {
                DecoratorArgValue::Type(_) => false,
                DecoratorArgValue::Expr(value) => spanned_expr_has(&value, pred),
            },
        })
    })
}

/// Checks a statement slice in source order, short-circuiting on first match.
fn any_expr_in_body_impl<F>(body: &[Spanned<Statement>], pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    body.iter().any(|stmt| statement_has_expr(&stmt.node, pred))
}

/// Checks a single statement and all expression-bearing descendants for a match.
fn statement_has_expr<F>(stmt: &Statement, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    // ---- Context: direct expression-bearing statement forms ----
    match stmt {
        Statement::Assignment(a) => spanned_expr_has(&a.value, pred),
        Statement::FieldAssignment(a) => spanned_expr_has(&a.object, pred) || spanned_expr_has(&a.value, pred),
        Statement::IndexAssignment(a) => {
            spanned_expr_has(&a.object, pred) || spanned_expr_has(&a.index, pred) || spanned_expr_has(&a.value, pred)
        }
        Statement::Return(Some(expr)) => spanned_expr_has(&expr, pred),
        Statement::Expr(expr) => spanned_expr_has(&expr, pred),
        Statement::VocabExpressionItem(item) => {
            spanned_expr_has(&item.expr, pred)
                || item
                    .modifiers
                    .iter()
                    .any(|modifier| spanned_expr_has(&modifier.value, pred))
        }
        Statement::CompoundAssignment(a) => spanned_expr_has(&a.value, pred),
        Statement::TupleUnpack(u) => spanned_expr_has(&u.value, pred),
        Statement::TupleAssign(a) => {
            a.targets.iter().any(|target| spanned_expr_has(&target, pred)) || spanned_expr_has(&a.value, pred)
        }
        Statement::ChainedAssignment(a) => spanned_expr_has(&a.value, pred),
        Statement::Assert(assert_stmt) => assert_has_expr(assert_stmt, pred),
        Statement::Surface(surface_stmt) => match &surface_stmt.payload {
            crate::ast::SurfaceStmtPayload::KeywordArgs(args) => args.iter().any(|arg| spanned_expr_has(&arg, pred)),
        },
        Statement::VocabBlock(block) => vocab_block_has_expr(block, pred),

        // ---- Context: control-flow statements ----
        Statement::If(s) => {
            if condition_has_expr(&s.condition, pred) || any_expr_in_body_impl(&s.then_body, pred) {
                return true;
            }

            for (condition, body) in &s.elif_branches {
                if condition_has_expr(condition, pred) || any_expr_in_body_impl(body, pred) {
                    return true;
                }
            }

            s.else_body
                .as_ref()
                .is_some_and(|else_body| any_expr_in_body_impl(else_body, pred))
        }
        Statement::Loop(s) => any_expr_in_body_impl(&s.body, pred),
        Statement::While(s) => condition_has_expr(&s.condition, pred) || any_expr_in_body_impl(&s.body, pred),
        Statement::For(s) => spanned_expr_has(&s.iter, pred) || any_expr_in_body_impl(&s.body, pred),
        Statement::Unsafe(s) => any_expr_in_body_impl(&s.body, pred),
        Statement::Break(Some(expr)) => spanned_expr_has(&expr, pred),
        Statement::Return(None) | Statement::Break(None) | Statement::Pass | Statement::Continue => false,
    }
}

/// Return whether an assert pattern contains an expression.
fn assert_has_expr<F>(assert_stmt: &crate::ast::AssertStmt, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    let has_core_expr = match &assert_stmt.kind {
        AssertKind::Condition(condition) => spanned_expr_has(&condition, pred),
        AssertKind::IsPattern { value, .. } => spanned_expr_has(&value, pred),
        AssertKind::Raises { call, .. } => spanned_expr_has(&call, pred),
    };
    has_core_expr
        || assert_stmt
            .message
            .as_ref()
            .is_some_and(|message| spanned_expr_has(&message, pred))
}

/// Return whether a condition pattern contains an expression.
fn condition_has_expr<F>(condition: &Condition, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    match condition {
        Condition::Expr(expr) => spanned_expr_has(&expr, pred),
        Condition::Let { value, .. } => spanned_expr_has(&value, pred),
    }
}

/// Preserve the source range supplied by an enclosing statement or expression.
fn spanned_expr_has<F>(expr: &Spanned<Expr>, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    expr_has(&expr.node, Some(expr.span), pred)
}

/// Recursive expression walker used by all traversal entry points.
///
/// Visits `expr` first (pre-order) and then descends into child expressions in source order until `pred` returns
/// `true`.
fn expr_has<F>(expr: &Expr, span: Option<Span>, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    if pred(expr, span) {
        return true;
    }

    // ---- Context: literal / leaf expressions ----
    match expr {
        Expr::Ident(_) | Expr::Literal(_) | Expr::SelfExpr => false,

        // ---- Context: unary / binary / call-like expressions ----
        Expr::Binary(left, _, right) | Expr::Index(left, right) => {
            spanned_expr_has(&left, pred) || spanned_expr_has(&right, pred)
        }
        Expr::Unary(_, operand)
        | Expr::Try(operand)
        | Expr::Paren(operand)
        | Expr::Field(operand, _)
        | Expr::BracketCallee(operand) => spanned_expr_has(&operand, pred),
        Expr::Call(callee, _type_args, args) => {
            spanned_expr_has(&callee, pred) || args.iter().any(|arg| call_arg_has_expr(arg, pred))
        }
        Expr::MethodCall(base, _, _type_args, args) => {
            spanned_expr_has(&base, pred) || args.iter().any(|arg| call_arg_has_expr(arg, pred))
        }
        Expr::Constructor(_, args) => args.iter().any(|arg| call_arg_has_expr(arg, pred)),

        // ---- Context: structured / control-flow expressions ----
        Expr::Slice(base, slice) => {
            spanned_expr_has(&base, pred)
                || slice.start.as_ref().is_some_and(|expr| spanned_expr_has(&expr, pred))
                || slice.end.as_ref().is_some_and(|expr| spanned_expr_has(&expr, pred))
                || slice.step.as_ref().is_some_and(|expr| spanned_expr_has(&expr, pred))
        }
        Expr::Match(scrutinee, arms) => {
            spanned_expr_has(&scrutinee, pred) || arms.iter().any(|arm| match_arm_has_expr(&arm.node, pred))
        }
        Expr::If(if_expr) => {
            spanned_expr_has(&if_expr.condition, pred)
                || any_expr_in_body_impl(&if_expr.then_body, pred)
                || if_expr
                    .else_body
                    .as_ref()
                    .is_some_and(|else_body| any_expr_in_body_impl(else_body, pred))
        }
        Expr::Loop(loop_expr) => any_expr_in_body_impl(&loop_expr.body, pred),
        Expr::Generator(generator) => {
            spanned_expr_has(&generator.expr, pred)
                || generator.clauses.iter().any(|clause| match clause {
                    ComprehensionClause::For { iter, .. } => spanned_expr_has(&iter, pred),
                    ComprehensionClause::If(condition) => spanned_expr_has(&condition, pred),
                })
        }
        Expr::ListComp(comp) => {
            spanned_expr_has(&comp.expr, pred)
                || spanned_expr_has(&comp.iter, pred)
                || comp
                    .filter
                    .as_ref()
                    .is_some_and(|filter| spanned_expr_has(&filter, pred))
        }
        Expr::DictComp(comp) => {
            spanned_expr_has(&comp.key, pred)
                || spanned_expr_has(&comp.value, pred)
                || spanned_expr_has(&comp.iter, pred)
                || comp
                    .filter
                    .as_ref()
                    .is_some_and(|filter| spanned_expr_has(&filter, pred))
        }
        Expr::Closure(params, body) => params_have_expr(params, pred) || spanned_expr_has(&body, pred),
        Expr::Range { start, end, .. } => spanned_expr_has(&start, pred) || spanned_expr_has(&end, pred),
        Expr::Surface(surface_expr) => surface_has_expr(&surface_expr.payload, pred),

        // ---- Context: collection / interpolation expressions ----
        Expr::Tuple(items) | Expr::Set(items) => items.iter().any(|item| spanned_expr_has(&item, pred)),
        Expr::List(entries) => entries.iter().any(|entry| match entry {
            ListEntry::Element(value) | ListEntry::Spread(value) => spanned_expr_has(&value, pred),
        }),
        Expr::Dict(entries) => entries.iter().any(|entry| match entry {
            DictEntry::Pair(key, value) => spanned_expr_has(&key, pred) || spanned_expr_has(&value, pred),
            DictEntry::Spread(value) => spanned_expr_has(&value, pred),
        }),
        Expr::FString(parts) => parts.iter().any(|part| match part {
            crate::ast::FStringPart::Literal(_) => false,
            crate::ast::FStringPart::Expr { expr, .. } => spanned_expr_has(&expr, pred),
        }),
        Expr::Yield(Some(expr)) => spanned_expr_has(&expr, pred),
        Expr::VocabBlock(block) => vocab_block_has_expr(block, pred),
        Expr::Partial(partial) => {
            spanned_expr_has(&partial.target, pred) || partial_args_have_expr(&partial.args, pred)
        }
        Expr::Embedded(fragment) => fragment.holes().iter().any(|hole| spanned_expr_has(&hole, pred)),
        Expr::Yield(None) => false,
    }
}

/// Visit a match arm's guard before its body, stopping as soon as the predicate matches.
fn match_arm_has_expr<F>(arm: &MatchArm, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    if arm.guard.as_ref().is_some_and(|guard| spanned_expr_has(&guard, pred)) {
        return true;
    }
    match &arm.body {
        MatchBody::Expr(value) => spanned_expr_has(&value, pred),
        MatchBody::Block(body) => any_expr_in_body_impl(body, pred),
    }
}

/// Visit surface expression operands without treating paths, patterns or types as expression children.
fn surface_has_expr<F>(surface: &SurfaceExprPayload, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    match surface {
        SurfaceExprPayload::PrefixUnary(expr) => spanned_expr_has(&expr, pred),
        SurfaceExprPayload::RaceFor(race) => race.arms.iter().any(|arm| {
            spanned_expr_has(&arm.awaitable, pred)
                || match &arm.body {
                    RaceForBody::Expr(expr) => spanned_expr_has(&expr, pred),
                    RaceForBody::Block(stmts) => any_expr_in_body_impl(stmts, pred),
                }
        }),
        SurfaceExprPayload::LeadingDotPath { .. } => false,
        SurfaceExprPayload::ScopedGlyph { left, right, .. } => {
            spanned_expr_has(&left, pred) || spanned_expr_has(&right, pred)
        }
        SurfaceExprPayload::ScopedSymbolCall { args, .. } => args.iter().any(|arg| call_arg_has_expr(arg, pred)),
    }
}

/// Checks a call argument expression for a match.
fn call_arg_has_expr<F>(arg: &CallArg, pred: &mut F) -> bool
where
    F: FnMut(&Expr, Option<Span>) -> bool,
{
    match arg {
        CallArg::Positional(expr)
        | CallArg::Named(_, expr)
        | CallArg::PositionalUnpack(expr)
        | CallArg::KeywordUnpack(expr) => spanned_expr_has(&expr, pred),
    }
}

/// Check if the program imports from `std.<module>` (or any submodule).
///
/// This is the import-driven feature activation mechanism prescribed by RFC 022: when the compiler resolves an
/// import from a `std.*` module, it activates the corresponding feature.
pub fn has_stdlib_import(program: &Program, module: &str) -> bool {
    use incan_lang::lang::stdlib::STDLIB_ROOT;
    program.declarations.iter().any(|decl| {
        let Declaration::Import(import) = &decl.node else {
            return false;
        };
        match &import.kind {
            ImportKind::Module(path) => {
                path.segments.len() >= 2 && path.segments[0] == STDLIB_ROOT && path.segments[1] == module
            }
            ImportKind::From { module: m, .. } => {
                m.segments.len() >= 2 && m.segments[0] == STDLIB_ROOT && m.segments[1] == module
            }
            _ => false,
        }
    })
}
