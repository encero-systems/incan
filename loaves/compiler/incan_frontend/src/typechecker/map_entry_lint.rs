//! The `map_entry` preview lint (INCAN-T0152): a presence test on a dict key that guards an insert or an index of the
//! same key in the same dict. `setdefault` inserts and returns in one call, and `get` answers presence and lends the
//! value in one call, so the test is a second search the program does not need.
//!
//! The rule reads syntax only. It compares the tested dict and key with the indexed ones by their written form, so
//! `counts[word]` after `word not in counts` matches and `counts[other]` does not. Whether the tested value is a dict
//! is asked of the caller: the checker answers from the checked type at the dict's span, and the repository survey
//! answers yes for every candidate.
//!
//! The rule is not emitted by a normal check. Turning it on is one line in `program_check.rs`, after the checker's own
//! lints: `self.warnings.extend(map_entry_lint::map_entry_sites(program, &|span| self.checked_dict_at(span)));`.

use crate::ast::{
    BinaryOp, Condition, Declaration, Expr, IfStmt, IndexAssignmentStmt, MatchBody, MethodDecl, Program, Span, Spanned,
    Statement,
};
use crate::ast_walk::any_expr_in_body;
use crate::diagnostics::{CompileError, lints};
use crate::typechecker::TypeChecker;
use incan_lang::lang::types::collections::{self, CollectionTypeId};

impl TypeChecker {
    /// Whether the checked value at `span` is a dict, read through a shared or exclusive borrow.
    pub fn checked_dict_at(&self, span: Span) -> bool {
        let mut ty = self.type_info.expr_type(span);
        while let Some(crate::typechecker::ResolvedType::Ref(inner) | crate::typechecker::ResolvedType::RefMut(inner)) =
            ty
        {
            ty = Some(inner.as_ref());
        }
        matches!(ty, Some(crate::typechecker::ResolvedType::Generic(base, _))
            if base == collections::as_str(CollectionTypeId::Dict))
    }
}

/// Every site of `program` where a presence test guards an insert or an index of the tested key. `is_dict` answers
/// whether the tested value at a span is a dict.
pub fn map_entry_sites(program: &Program, is_dict: &dyn Fn(Span) -> bool) -> Vec<CompileError> {
    let mut found = Vec::new();
    for declaration in &program.declarations {
        declaration_sites(declaration, is_dict, &mut found);
    }
    found
}

/// Record into `found` the sites of one declaration: a function's body, every method body of a model, class, trait,
/// newtype or enum, and the declarations of a test module.
fn declaration_sites(
    declaration: &Spanned<Declaration>,
    is_dict: &dyn Fn(Span) -> bool,
    found: &mut Vec<CompileError>,
) {
    let methods: &[Spanned<MethodDecl>] = match &declaration.node {
        Declaration::Function(function) => return body_sites(&function.body, is_dict, found),
        Declaration::TestModule(module) => {
            for inner in &module.body {
                declaration_sites(inner, is_dict, found);
            }
            return;
        }
        Declaration::Model(model) => &model.methods,
        Declaration::Class(class) => &class.methods,
        Declaration::Trait(trait_decl) => &trait_decl.methods,
        Declaration::Newtype(newtype) => &newtype.methods,
        Declaration::Enum(enum_decl) => &enum_decl.methods,
        _ => return,
    };
    for method in methods {
        if let Some(body) = &method.node.body {
            body_sites(body, is_dict, found);
        }
    }
}

/// Walk every statement of `body`, nested blocks included, and record each guarded `if` once.
fn body_sites(body: &[Spanned<Statement>], is_dict: &dyn Fn(Span) -> bool, found: &mut Vec<CompileError>) {
    for statement in body {
        match &statement.node {
            Statement::If(branch) => {
                if_sites(branch, is_dict, found);
                for (_, nested) in branch.branches() {
                    body_sites(nested, is_dict, found);
                }
                if let Some(otherwise) = &branch.else_body {
                    body_sites(otherwise, is_dict, found);
                }
            }
            Statement::While(loop_) => body_sites(&loop_.body, is_dict, found),
            Statement::For(loop_) => body_sites(&loop_.body, is_dict, found),
            Statement::Loop(loop_) => body_sites(&loop_.body, is_dict, found),
            Statement::Unsafe(block) => body_sites(&block.body, is_dict, found),
            Statement::Expr(expression) => {
                if let Expr::Match(_, arms) = &expression.node {
                    for arm in arms {
                        if let MatchBody::Block(nested) = &arm.node.body {
                            body_sites(nested, is_dict, found);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Check each tested branch of one `if`: `key not in table` guarding an insert in its own body, or an index in the
/// body that runs when the key is present.
fn if_sites(branch: &IfStmt, is_dict: &dyn Fn(Span) -> bool, found: &mut Vec<CompileError>) {
    for (condition, body) in branch.branches() {
        let Some((table, key, absent, test)) = presence_test(condition) else {
            continue;
        };
        if !is_dict(table.span) {
            continue;
        }
        let (Some(table_text), Some(key_text)) = (written(&table.node), written(&key.node)) else {
            continue;
        };
        if absent {
            if let Some(insert) = guarded_insert(body, &table_text, &key_text) {
                found.push(lints::map_entry_insert(&table_text, &key_text, test, insert));
            }
            continue;
        }
        if indexes(body, &table_text, &key_text) {
            found.push(lints::map_entry_index(&table_text, &key_text, test));
        }
    }
}

/// The dict, the key, whether the test asks for absence, and the test's span, of a `key in table` or `key not in
/// table` condition.
fn presence_test(condition: &Condition) -> Option<(&Spanned<Expr>, &Spanned<Expr>, bool, Span)> {
    let Condition::Expr(test) = condition else {
        return None;
    };
    let Expr::Binary(key, operation, table) = &test.node else {
        return None;
    };
    match operation {
        BinaryOp::In => Some((table, key, false, test.span)),
        BinaryOp::NotIn => Some((table, key, true, test.span)),
        _ => None,
    }
}

/// The span of a plain `table[key] = value` among the top-level statements of `body`.
fn guarded_insert(body: &[Spanned<Statement>], table: &str, key: &str) -> Option<Span> {
    body.iter().find_map(|statement| match &statement.node {
        Statement::IndexAssignment(assignment)
            if assignment.compound_op.is_none() && targets(assignment, table, key) =>
        {
            Some(statement.span)
        }
        _ => None,
    })
}

/// Whether `body` reads `table[key]` or writes it with a compound operator, at any depth.
fn indexes(body: &[Spanned<Statement>], table: &str, key: &str) -> bool {
    let reads = any_expr_in_body(body, |expression| {
        matches!(expression, Expr::Index(base, index)
            if written(&base.node).as_deref() == Some(table) && written(&index.node).as_deref() == Some(key))
    });
    reads || compound_writes(body, table, key)
}

/// Whether `body` writes `table[key]` with a compound operator such as `+=`, in its own statements or in a nested
/// `if`, `while`, `for` or `loop` body.
fn compound_writes(body: &[Spanned<Statement>], table: &str, key: &str) -> bool {
    body.iter().any(|statement| match &statement.node {
        Statement::IndexAssignment(assignment) => assignment.compound_op.is_some() && targets(assignment, table, key),
        Statement::If(branch) => {
            branch.branches().any(|(_, nested)| compound_writes(nested, table, key))
                || branch
                    .else_body
                    .as_deref()
                    .is_some_and(|otherwise| compound_writes(otherwise, table, key))
        }
        Statement::While(loop_) => compound_writes(&loop_.body, table, key),
        Statement::For(loop_) => compound_writes(&loop_.body, table, key),
        Statement::Loop(loop_) => compound_writes(&loop_.body, table, key),
        _ => false,
    })
}

/// Whether an index assignment writes exactly `table[key]`, compared by written form.
fn targets(assignment: &IndexAssignmentStmt, table: &str, key: &str) -> bool {
    written(&assignment.object.node).as_deref() == Some(table)
        && written(&assignment.index.node).as_deref() == Some(key)
}

/// The written form of a name, a field path, a literal or an index of those; `None` for anything a second evaluation
/// could change, such as a call.
fn written(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Ident(name) => Some(name.clone()),
        Expr::SelfExpr => Some("self".into()),
        Expr::Field(base, name) => Some(format!("{}.{name}", written(&base.node)?)),
        Expr::Index(base, index) => Some(format!("{}[{}]", written(&base.node)?, written(&index.node)?)),
        Expr::Paren(inner) => written(&inner.node),
        Expr::Literal(crate::ast::Literal::String(text)) => Some(format!("{text:?}")),
        Expr::Literal(literal) => Some(format!("{literal:?}")),
        _ => None,
    }
}

#[cfg(test)]
#[path = "map_entry_lint_tests.rs"]
mod tests;
