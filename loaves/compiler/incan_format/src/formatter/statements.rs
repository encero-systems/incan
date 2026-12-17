//! Statement formatting: assignments, control flow (if/elif/else, while, for), and compound statements.

use incan_lang::lang::keywords;
use incan_semantics_core::SurfaceFeatureKey;
use incan_syntax::ast::{
    AssertKind, AssertStmt, BindingKind, CompoundOp, Condition, Expr, ForStmt, IfStmt, LoopStmt, Pattern, Spanned,
    Statement, SurfaceStmtPayload, TupleAssignStmt, TupleUnpackStmt, UnsafeStmt, WhileStmt,
};

use super::Formatter;
use crate::writer::WriterCheckpoint;

impl Formatter {
    /// Format one statement and preserve its leading blank-line intent.
    pub(super) fn format_statement(&mut self, stmt: &Spanned<Statement>) {
        self.writer.blank_lines(usize::from(stmt.leading_blank_lines));
        match &stmt.node {
            Statement::Expr(expr) => {
                self.format_statement_value(expr);
                if !self.writer.is_at_line_start() {
                    self.writer.newline();
                }
            }
            Statement::VocabExpressionItem(item) => {
                self.format_vocab_expression_item_contents(item);
                self.writer.newline();
            }
            Statement::Assert(assert_stmt) => self.format_assert(assert_stmt),
            Statement::Assignment(assignment)
                if let Expr::Closure(parameters, body) = &assignment.value.node
                    && let Expr::ForwardingSuite(suite) = &body.node =>
            {
                self.writer.write("def ");
                self.writer.write(&assignment.name);
                self.writer.write("(");
                self.format_params(parameters);
                self.writer.write(") -> ");
                self.format_type(&suite.result.node);
                self.writer.writeln(":");
                self.format_forwarding_suite(suite);
            }
            Statement::Assignment(_)
            | Statement::FieldAssignment(_)
            | Statement::IndexAssignment(_)
            | Statement::CompoundAssignment(_) => {
                self.write_assignment_statement(&stmt.node);
                self.writer.newline();
            }
            Statement::Return(expr) => {
                self.writer.write("return");
                if let Some(e) = expr {
                    self.writer.write(" ");
                    self.format_statement_value(e);
                }
                self.writer.newline();
            }
            Statement::If(if_stmt) => self.format_if(if_stmt),
            Statement::Loop(loop_stmt) => self.format_loop(loop_stmt),
            Statement::While(while_stmt) => self.format_while(while_stmt),
            Statement::For(for_stmt) => self.format_for(for_stmt),
            Statement::Unsafe(unsafe_stmt) => self.format_unsafe(unsafe_stmt),
            Statement::Surface(surface_stmt) => match (&surface_stmt.key, &surface_stmt.payload) {
                (SurfaceFeatureKey::SoftKeyword(id), SurfaceStmtPayload::KeywordArgs(args)) => {
                    self.writer.write(keywords::as_str(*id));
                    self.writer.write(" ");
                    for (idx, arg) in args.iter().enumerate() {
                        if idx > 0 {
                            self.writer.write(", ");
                        }
                        self.format_spanned_expr(arg);
                    }
                    self.writer.newline();
                }
                _ => self.writer.writeln("<surface_stmt>"),
            },
            Statement::VocabBlock(vocab_block) => {
                for decorator in &vocab_block.decorators {
                    self.writer.write("@");
                    self.writer.writeln(&decorator.node.path.segments.join("."));
                }
                self.format_vocab_block_header(vocab_block);
                self.writer.writeln(":");
                self.writer.indent();
                for stmt in &vocab_block.body {
                    self.format_statement(stmt);
                }
                if vocab_block.body.is_empty() {
                    self.writer.writeln("pass");
                }
                self.writer.dedent();
            }
            Statement::Pass => self.writer.writeln("pass"),
            Statement::Break(value) => {
                self.writer.write("break");
                if let Some(value) = value {
                    self.writer.write(" ");
                    self.format_statement_value(value);
                }
                self.writer.newline();
            }
            Statement::Continue => self.writer.writeln("continue"),
            Statement::TupleUnpack(unpack) => self.format_tuple_unpack(unpack, TupleValueLayout::Bare),
            Statement::TupleAssign(assign) => self.format_tuple_assign(assign, TupleValueLayout::Bare),
            Statement::ChainedAssignment(ca) => {
                match ca.binding {
                    BindingKind::Let => self.writer.write("let "),
                    BindingKind::Mutable => self.writer.write("mut "),
                    BindingKind::Inferred | BindingKind::Reassign => {}
                }
                for (i, target) in ca.targets.iter().enumerate() {
                    if i > 0 {
                        self.writer.write(" = ");
                    }
                    self.writer.write(target);
                }
                self.writer.write(" = ");
                self.format_statement_value(&ca.value);
                self.writer.newline();
            }
        }
    }

    /// Write the statement body of a nested forwarding declaration.
    pub(super) fn format_forwarding_suite(&mut self, suite: &incan_syntax::ast::ForwardingSuite) {
        self.writer.indent();
        for statement in &suite.body {
            self.format_statement(statement);
        }
        self.writer.dedent();
    }

    /// Format an ordinary or parser-desugared compound assignment value.
    fn format_assignment_value(&mut self, value: &Spanned<Expr>, compound_op: Option<CompoundOp>) {
        if let Some(op) = compound_op
            && let Expr::Binary(_, binary_op, rhs) = &value.node
            && *binary_op == op.binary_op()
        {
            self.writer.write(" ");
            self.writer.write(op.source_spelling());
            self.writer.write(" ");
            self.format_statement_value(rhs);
            return;
        }

        self.writer.write(" = ");
        self.format_statement_value(value);
    }

    /// Write a binding, reassignment, field, index or compound assignment without ending the line. Returns whether
    /// `stmt` is one of those assignments.
    fn write_assignment_statement(&mut self, stmt: &Statement) -> bool {
        match stmt {
            Statement::Assignment(assign) => {
                match assign.binding {
                    BindingKind::Let => self.writer.write("let "),
                    BindingKind::Mutable => self.writer.write("mut "),
                    BindingKind::Inferred | BindingKind::Reassign => {}
                }
                self.writer.write(&assign.name);
                if let Some(ty) = &assign.ty {
                    self.writer.write(": ");
                    self.format_type(&ty.node);
                }
                self.writer.write(" = ");
                self.format_statement_value(&assign.value);
            }
            Statement::FieldAssignment(assign) => {
                self.format_spanned_expr(&assign.object);
                self.writer.write(".");
                self.writer.write(&assign.field);
                self.format_assignment_value(&assign.value, assign.compound_op);
            }
            Statement::IndexAssignment(assign) => {
                self.format_spanned_expr(&assign.object);
                self.writer.write("[");
                self.in_brackets(|formatter| formatter.format_spanned_expr(&assign.index));
                self.writer.write("]");
                self.format_assignment_value(&assign.value, assign.compound_op);
            }
            Statement::CompoundAssignment(assign) => {
                self.writer.write(&assign.name);
                self.writer.write(" ");
                self.writer.write(assign.op.source_spelling());
                self.writer.write(" ");
                self.format_statement_value(&assign.value);
            }
            _ => return false,
        }
        true
    }

    /// Format an assert statement.
    fn format_assert(&mut self, assert_stmt: &AssertStmt) {
        self.writer.write("assert ");
        match &assert_stmt.kind {
            AssertKind::Condition(condition) => self.format_spanned_expr(condition),
            AssertKind::IsPattern { value, pattern } => {
                self.format_spanned_expr(value);
                self.writer.write(" is ");
                self.format_spanned_pattern(pattern);
            }
            AssertKind::Raises { call, error_type } => {
                self.format_spanned_expr(call);
                self.writer.write(" raises ");
                self.format_type(&error_type.node);
            }
        }
        if let Some(message) = &assert_stmt.message {
            self.writer.write(", ");
            self.format_spanned_expr(message);
        }
        self.writer.newline();
    }

    /// Format a branch or a lexical context suite.
    fn format_if(&mut self, if_stmt: &IfStmt) {
        self.writer.write(if if_stmt.with_context { "with " } else { "if " });
        self.format_condition(&if_stmt.condition);
        self.writer.writeln(":");
        self.writer.indent();
        for stmt in &if_stmt.then_body {
            self.format_statement(stmt);
        }
        if if_stmt.then_body.is_empty() {
            self.writer.writeln("pass");
        }
        self.writer.dedent();

        for (elif_cond, elif_body) in &if_stmt.elif_branches {
            self.writer.write("elif ");
            self.format_condition(elif_cond);
            self.writer.writeln(":");
            self.writer.indent();
            for stmt in elif_body {
                self.format_statement(stmt);
            }
            if elif_body.is_empty() {
                self.writer.writeln("pass");
            }
            self.writer.dedent();
        }

        if let Some(else_body) = &if_stmt.else_body {
            self.writer.writeln("else:");
            self.writer.indent();
            for stmt in else_body {
                self.format_statement(stmt);
            }
            if else_body.is_empty() {
                self.writer.writeln("pass");
            }
            self.writer.dedent();
        }
    }

    /// Format a loop statement.
    fn format_loop(&mut self, loop_stmt: &LoopStmt) {
        self.writer.writeln("loop:");
        self.writer.indent();
        for stmt in &loop_stmt.body {
            self.format_statement(stmt);
        }
        if loop_stmt.body.is_empty() {
            self.writer.writeln("pass");
        }
        self.writer.dedent();
    }

    /// Format a while statement.
    fn format_while(&mut self, while_stmt: &WhileStmt) {
        self.writer.write("while ");
        self.format_condition(&while_stmt.condition);
        self.writer.writeln(":");
        self.writer.indent();
        for stmt in &while_stmt.body {
            self.format_statement(stmt);
        }
        if while_stmt.body.is_empty() {
            self.writer.writeln("pass");
        }
        self.writer.dedent();
    }

    /// Format a `for` statement and its Python-shaped loop pattern.
    fn format_for(&mut self, for_stmt: &ForStmt) {
        self.writer.write("for ");
        self.format_for_pattern(&for_stmt.pattern.node);
        self.writer.write(" in ");
        self.format_suite_header_expr(&for_stmt.iter);
        self.writer.writeln(":");
        self.writer.indent();
        for stmt in &for_stmt.body {
            self.format_statement(stmt);
        }
        if for_stmt.body.is_empty() {
            self.writer.writeln("pass");
        }
        self.writer.dedent();
    }

    /// Format an acknowledgment block without changing the surrounding statement scope.
    fn format_unsafe(&mut self, unsafe_stmt: &UnsafeStmt) {
        self.writer.writeln("unsafe:");
        self.writer.indent();
        for stmt in &unsafe_stmt.body {
            self.format_statement(stmt);
        }
        if unsafe_stmt.body.is_empty() {
            self.writer.writeln("pass");
        }
        self.writer.dedent();
    }

    /// Format a `for`-target pattern using the grammar's unparenthesized tuple-target spelling.
    pub(super) fn format_for_pattern(&mut self, pattern: &Pattern) {
        if let Pattern::Tuple(items) = pattern {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    self.writer.write(", ");
                }
                self.format_spanned_pattern(item);
            }
        } else {
            self.format_pattern(pattern);
        }
    }

    /// Format a conditional expression.
    fn format_condition(&mut self, condition: &Condition) {
        match condition {
            Condition::Expr(expr) => self.format_suite_header_expr(expr),
            Condition::Let { pattern, value } => {
                self.writer.write("let ");
                self.format_spanned_pattern(pattern);
                self.writer.write(" = ");
                self.format_suite_header_expr(value);
            }
        }
    }

    /// Group an exposed fluent header chain so its continuation indentation cannot consume the following suite.
    ///
    /// Unparenthesized fluent chains are valid in assignments, but in a header their continuation indent would also
    /// be the suite's indent. An explicit closing parenthesis ends the expression before the suite's colon.
    pub(super) fn format_suite_header_expr(&mut self, expr: &Spanned<Expr>) {
        let checkpoint = self.writer.checkpoint();
        self.format_spanned_expr(expr);
        if self.group_long_logical_chain(expr, checkpoint) {
            return;
        }
        // A header is no fluent tail, so its chain stays inline until the parentheses added here enclose it.
        let overflowed = self.writer.output_since_contains_newline(checkpoint) || self.writer.line_length_exceeded();
        if !overflowed || !Self::has_fluent_header_chain(&expr.node) {
            return;
        }
        self.writer.restore(checkpoint);
        self.format_parenthesized_expr(expr);
    }

    /// Write a statement's value, which ends its line, grouping a long `and`/`or` chain the way a header does.
    pub(super) fn format_statement_value(&mut self, expr: &Spanned<Expr>) {
        let checkpoint = self.writer.checkpoint();
        self.format_tail_expr(expr);
        self.group_long_logical_chain(expr, checkpoint);
    }

    /// Re-lay an `and`/`or` chain written since `checkpoint` that wrapped or overflowed its line, one operand per line
    /// inside added parentheses, and return whether it did. Only brackets let the chain break between its operands.
    fn group_long_logical_chain(&mut self, expr: &Spanned<Expr>, checkpoint: WriterCheckpoint) -> bool {
        if !Self::is_logical_binary_chain(&expr.node)
            || !(self.writer.output_since_contains_newline(checkpoint) || self.writer.line_length_exceeded())
        {
            return false;
        }
        self.writer.restore(checkpoint);
        self.format_parenthesized_logical_chain(expr);
        true
    }

    /// Identify an ungrouped chain with at least two method segments, including a trailing propagation operator.
    fn has_fluent_header_chain(expr: &Expr) -> bool {
        match expr {
            Expr::Try(inner) => Self::has_fluent_header_chain(&inner.node),
            Expr::MethodCall(receiver, _, _, _) => matches!(receiver.node, Expr::MethodCall(_, _, _, _)),
            _ => false,
        }
    }

    /// Render one explicit grouping consistently, putting a multiline expression between separate delimiter lines.
    pub(super) fn format_parenthesized_expr(&mut self, expr: &Spanned<Expr>) {
        let checkpoint = self.writer.checkpoint();
        self.writer.write("(");
        self.in_brackets(|formatter| formatter.format_spanned_expr(expr));
        self.writer.write(")");
        if !self.writer.output_since_contains_newline(checkpoint) {
            return;
        }
        self.writer.restore(checkpoint);
        self.writer.writeln("(");
        self.writer.indent();
        self.in_brackets(|formatter| formatter.format_spanned_expr(expr));
        self.writer.newline();
        self.writer.dedent();
        self.writer.write(")");
    }
}

/// How the right side of a tuple unpacking or tuple assignment is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TupleValueLayout {
    /// Statement position: a tuple of two or more elements is written bare, `a, b = b, a`, which parses to the same
    /// tuple as `a, b = (b, a)`.
    Bare,
    /// An item of a braced vocab body, where a comma separates items: a tuple keeps its parentheses.
    Parenthesized,
}

impl Formatter {
    /// Write `a, b = value` (with its `let` / `mut` spelling), laying the value out as `layout` says.
    pub(super) fn format_tuple_unpack(&mut self, unpack: &TupleUnpackStmt, layout: TupleValueLayout) {
        match unpack.binding {
            BindingKind::Let => self.writer.write("let "),
            BindingKind::Mutable => self.writer.write("mut "),
            BindingKind::Inferred | BindingKind::Reassign => {}
        }
        for (i, name) in unpack.names.iter().enumerate() {
            if i > 0 {
                self.writer.write(", ");
            }
            self.writer.write(name);
        }
        self.writer.write(" = ");
        self.format_tuple_statement_value(&unpack.value, layout);
        self.writer.newline();
    }

    /// Write `target, target = value`, laying the value out as `layout` says.
    pub(super) fn format_tuple_assign(&mut self, assign: &TupleAssignStmt, layout: TupleValueLayout) {
        for (i, target) in assign.targets.iter().enumerate() {
            if i > 0 {
                self.writer.write(", ");
            }
            self.format_spanned_expr(target);
        }
        self.writer.write(" = ");
        self.format_tuple_statement_value(&assign.value, layout);
        self.writer.newline();
    }

    /// Write the right side of a tuple statement: a tuple of two or more elements without parentheses when `layout` is
    /// [`TupleValueLayout::Bare`]; an empty or one-element tuple, and every other value, as the expression it is.
    fn format_tuple_statement_value(&mut self, value: &Spanned<Expr>, layout: TupleValueLayout) {
        match &value.node {
            Expr::Tuple(items) if layout == TupleValueLayout::Bare && items.len() >= 2 => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.writer.write(", ");
                    }
                    self.format_spanned_expr(item);
                }
            }
            _ => self.format_spanned_expr(value),
        }
    }
}
