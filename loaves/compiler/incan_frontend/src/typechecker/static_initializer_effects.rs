//! Evaluate the source slots that can contribute to one owner's static initializer effects.

use std::collections::{BTreeSet, HashMap};

use super::{
    AssertKind, AssertStmt, CallArg, CanonicalSymbolId, ComprehensionClause, Condition, DictComp, DictEntry, Expr,
    FStringPart, GeneratorExpr, IfExpr, IfStmt, ListComp, ListEntry, MatchArm, MatchBody, RaceForBody,
    SemanticSourceTargetKind, Span, Spanned, Statement, SurfaceExprPayload, SymbolOrigin, TypeCheckInfo,
};

/// An observed static read or an assignment at a specific source position.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Effect {
    Read(usize),
    Write(usize, Span),
}

/// The direct effects and selected source callees of one reachable owner.
#[derive(Default)]
pub(super) struct LocalEffects {
    pub(super) direct: BTreeSet<Effect>,
    pub(super) calls: BTreeSet<Span>,
}

/// Borrow the checked reference and write facts used to inventory one source initializer or callable.
pub(super) struct EffectCollector<'check> {
    pub(super) info: &'check TypeCheckInfo,
    pub(super) origin: &'check SymbolOrigin,
    pub(super) statics: &'check HashMap<Span, usize>,
    pub(super) effects: LocalEffects,
}

impl EffectCollector<'_> {
    /// Visit evaluated expression slots, retaining checked static reads and exact source call edges. Closure
    /// creation leaves its deferred body outside the current owner.
    pub(super) fn expression(&mut self, expr: &Spanned<Expr>) {
        match &expr.node {
            Expr::Ident(_) => self.read(expr.span),
            Expr::Literal(_) | Expr::SelfExpr | Expr::Yield(None) => {}
            Expr::Binary(left, _, right) => {
                self.expression(left);
                self.expression(right);
            }
            Expr::Unary(_, inner)
            | Expr::Try(inner)
            | Expr::Paren(inner)
            | Expr::Yield(Some(inner))
            | Expr::BracketCallee(inner) => {
                self.expression(inner);
            }
            Expr::Call(func, _type_args, args) => self.call_expression(func, args),
            Expr::MethodCall(object, _, _type_args, args) => {
                self.expression(object);
                self.arguments(args);
                self.call(expr.span);
            }
            Expr::Partial(partial) => {
                self.expression(&partial.target);
                for arg in &partial.args {
                    self.expression(&arg.value);
                }
            }
            Expr::Index(object, index) => {
                self.expression(object);
                self.expression(index);
            }
            Expr::Slice(target, slice) => {
                self.expression(target);
                if let Some(start) = &slice.start {
                    self.expression(start);
                }
                if let Some(end) = &slice.end {
                    self.expression(end);
                }
                if let Some(step) = &slice.step {
                    self.expression(step);
                }
            }
            Expr::Field(object, _) => {
                self.expression(object);
                self.read(expr.span);
            }
            Expr::Tuple(items) | Expr::Set(items) => {
                for item in items {
                    self.expression(item);
                }
            }
            Expr::List(items) => {
                self.list(items);
            }
            Expr::Dict(items) => {
                self.dictionary(items);
            }
            Expr::FString(parts) => {
                self.formatted_string(parts);
            }
            Expr::Range { start, end, .. } => {
                self.expression(start);
                self.expression(end);
            }
            Expr::Constructor(_, args) => {
                self.arguments(args);
            }
            Expr::Match(scrutinee, arms) => {
                self.expression(scrutinee);
                self.match_arms(arms);
            }
            Expr::If(if_expr) => {
                self.if_expression(if_expr);
            }
            Expr::Loop(loop_expr) => {
                for stmt in &loop_expr.body {
                    self.statement(stmt);
                }
            }
            Expr::Generator(generator) => {
                self.generator(generator);
            }
            Expr::ListComp(list_comp) => {
                self.list_comprehension(list_comp);
            }
            Expr::DictComp(dict_comp) => {
                self.dict_comprehension(dict_comp);
            }
            Expr::Closure(_, _) => {}
            Expr::Surface(surface) => self.surface(&surface.payload),
            Expr::VocabBlock(block) => {
                for arg in &block.header_args {
                    self.expression(arg);
                }
                for stmt in &block.body {
                    self.statement(stmt);
                }
            }
            // A static write can only be written in ordinary Incan, so only a fragment's expression holes can
            // reach one. `holes` is the single authority on which expressions those are (RFC 081, #1022).
            Expr::Embedded(fragment) => {
                for hole in fragment.holes() {
                    self.expression(hole);
                }
            }
        }
    }

    /// Collect the evaluated callee and arguments of a direct call, then follow the checked declaration edge.
    /// Parentheses and bracket-callee syntax can carry the identity on the enclosed expression.
    fn call_expression(&mut self, func: &Spanned<Expr>, args: &[CallArg]) {
        self.expression(func);
        self.arguments(args);
        let mut callee = func;
        while !self.call(callee.span) {
            callee = match &callee.node {
                Expr::Paren(inner) => inner,
                _ => match callee.bracket_callee() {
                    Some((_, head)) => head,
                    None => break,
                },
            };
        }
    }

    /// Walk a callable body in source order using its existing checked facts.
    pub(super) fn body(&mut self, body: &[Spanned<Statement>]) {
        for stmt in body {
            self.statement(stmt);
        }
    }

    /// Check dictionary keys, values and spreads in their written order.
    fn dictionary(&mut self, items: &[DictEntry]) {
        for item in items {
            match item {
                DictEntry::Pair(key, value) => {
                    self.expression(key);
                    self.expression(value);
                }
                DictEntry::Spread(value) => {
                    self.expression(value);
                }
            }
        }
    }

    /// Check list elements and spread values in their written order.
    fn list(&mut self, items: &[ListEntry]) {
        for item in items {
            let (ListEntry::Element(value) | ListEntry::Spread(value)) = item;
            self.expression(value);
        }
    }

    /// Visit interpolated values in a formatted string.
    fn formatted_string(&mut self, parts: &[FStringPart]) {
        for part in parts {
            if let FStringPart::Expr { expr, .. } = part {
                self.expression(expr);
            }
        }
    }

    /// Check a list comprehension's result, source and optional filter in source evaluation order.
    fn list_comprehension(&mut self, expr: &ListComp) {
        self.expression(&expr.expr);
        self.expression(&expr.iter);
        if let Some(filter) = &expr.filter {
            self.expression(filter);
        }
    }

    /// Check a dictionary comprehension's key, value, source and optional filter in source evaluation order.
    fn dict_comprehension(&mut self, expr: &DictComp) {
        self.expression(&expr.key);
        self.expression(&expr.value);
        self.expression(&expr.iter);
        if let Some(filter) = &expr.filter {
            self.expression(filter);
        }
    }

    /// Check each match guard before its expression or statement body.
    fn match_arms(&mut self, arms: &[Spanned<MatchArm>]) {
        for arm in arms {
            if let Some(guard) = &arm.node.guard {
                self.expression(guard);
            }
            match &arm.node.body {
                MatchBody::Expr(inner) => self.expression(inner),
                MatchBody::Block(body) => self.body(body),
            }
        }
    }

    /// Check the condition and both branches of an initializer-reachable if expression.
    fn if_expression(&mut self, expr: &IfExpr) {
        self.expression(&expr.condition);
        self.body(&expr.then_body);
        if let Some(body) = &expr.else_body {
            self.body(body);
        }
    }

    /// Check the generator result followed by its source and filter clauses, preserving existing traversal order.
    fn generator(&mut self, generator: &GeneratorExpr) {
        self.expression(&generator.expr);
        for clause in &generator.clauses {
            let expr = match clause {
                ComprehensionClause::For { iter, .. } => iter,
                ComprehensionClause::If(condition) => condition,
            };
            self.expression(expr);
        }
    }

    /// Check ordinary Incan slots within a surface payload, including race-arm bodies and scoped call arguments.
    fn surface(&mut self, payload: &SurfaceExprPayload) {
        match payload {
            SurfaceExprPayload::PrefixUnary(inner) => self.expression(inner),
            SurfaceExprPayload::RaceFor(race) => {
                for arm in &race.arms {
                    self.expression(&arm.awaitable);
                    match &arm.body {
                        RaceForBody::Expr(expr) => self.expression(expr),
                        RaceForBody::Block(body) => self.body(body),
                    }
                }
            }
            SurfaceExprPayload::LeadingDotPath { .. } => {}
            SurfaceExprPayload::ScopedGlyph { left, right, .. } => {
                self.expression(left);
                self.expression(right);
            }
            SurfaceExprPayload::ScopedSymbolCall { args, .. } => self.arguments(args),
        }
    }

    /// Visit each evaluated source argument, including the operand of an unpack.
    fn arguments(&mut self, args: &[CallArg]) {
        for arg in args {
            match arg {
                CallArg::Positional(expr)
                | CallArg::Named(_, expr)
                | CallArg::PositionalUnpack(expr)
                | CallArg::KeywordUnpack(expr) => {
                    self.expression(expr);
                }
            }
        }
    }

    /// Collect direct reads, writes and calls from the statement and its evaluated children.
    fn statement(&mut self, stmt: &Spanned<Statement>) {
        match &stmt.node {
            Statement::Assignment(_)
            | Statement::CompoundAssignment(_)
            | Statement::TupleUnpack(_)
            | Statement::ChainedAssignment(_) => {
                self.binding_assignment(stmt);
            }
            Statement::FieldAssignment(_) | Statement::IndexAssignment(_) | Statement::TupleAssign(_) => {
                self.place_assignment(stmt);
            }
            Statement::Assert(assert_stmt) => {
                self.assertion(assert_stmt);
            }
            Statement::If(if_stmt) => {
                self.if_statement(if_stmt);
            }
            Statement::Return(Some(expr)) | Statement::Expr(expr) | Statement::Break(Some(expr)) => {
                self.expression(expr);
            }
            Statement::Loop(loop_stmt) => {
                self.body(&loop_stmt.body);
            }
            Statement::While(while_stmt) => {
                self.condition(&while_stmt.condition);
                self.body(&while_stmt.body);
            }
            Statement::For(for_stmt) => {
                self.expression(&for_stmt.iter);
                self.body(&for_stmt.body);
            }
            Statement::Unsafe(unsafe_stmt) => {
                self.body(&unsafe_stmt.body);
            }
            Statement::VocabExpressionItem(item) => {
                self.expression(&item.expr);
                for modifier in &item.modifiers {
                    self.expression(&modifier.value);
                }
            }
            Statement::Return(None)
            | Statement::Pass
            | Statement::Break(None)
            | Statement::Continue
            | Statement::Surface(_)
            | Statement::VocabBlock(_) => {}
        }
    }

    /// Read the target identities written by the ordinary statement checker, preserving each source position.
    fn binding_assignment(&mut self, stmt: &Spanned<Statement>) {
        match &stmt.node {
            Statement::Assignment(assign) => {
                self.write_binding(&assign.name, assign.name_span, stmt.span);
                self.expression(&assign.value);
            }
            Statement::CompoundAssignment(assign) => {
                self.write_binding(&assign.name, assign.name_span, stmt.span);
                self.expression(&assign.value);
            }
            Statement::TupleUnpack(assign) => {
                self.named_assignments(&assign.names, &assign.name_spans, &assign.value, stmt.span);
            }
            Statement::ChainedAssignment(assign) => {
                self.named_assignments(&assign.targets, &assign.target_spans, &assign.value, stmt.span);
            }
            _ => {}
        }
    }

    /// Check each named assignment against its own checked write slot before visiting the shared value.
    fn named_assignments(&mut self, targets: &[String], spans: &[Span], value: &Spanned<Expr>, span: Span) {
        for (target, &target_span) in targets.iter().zip(spans) {
            self.write_binding(target, target_span, span);
        }
        self.expression(value);
    }

    /// Inventory the checked storage root and the evaluated operands of each projected assignment.
    fn place_assignment(&mut self, stmt: &Spanned<Statement>) {
        match &stmt.node {
            Statement::FieldAssignment(assign) => {
                self.write_place(&assign.object, assign.target_span);
                self.expression(&assign.object);
                self.expression(&assign.value);
            }
            Statement::IndexAssignment(assign) => {
                self.write_place(&assign.object, stmt.span);
                self.expression(&assign.object);
                self.expression(&assign.index);
                self.expression(&assign.value);
            }
            Statement::TupleAssign(assign) => {
                for target in &assign.targets {
                    self.write_place(target, target.span);
                    self.expression(target);
                }
                self.expression(&assign.value);
            }
            _ => {}
        }
    }

    /// Check the assertion value before its optional message for every assertion form.
    fn assertion(&mut self, assert_stmt: &AssertStmt) {
        match &assert_stmt.kind {
            AssertKind::Condition(condition) => self.expression(condition),
            AssertKind::IsPattern { value, .. } => self.expression(value),
            AssertKind::Raises { call, .. } => self.expression(call),
        }
        if let Some(message) = &assert_stmt.message {
            self.expression(message);
        }
    }

    /// Check an if statement's condition and branches in written order, including each elif condition.
    fn if_statement(&mut self, if_stmt: &IfStmt) {
        self.condition(&if_stmt.condition);
        for inner in &if_stmt.then_body {
            self.statement(inner);
        }
        for (condition, body) in &if_stmt.elif_branches {
            self.condition(condition);
            for inner in body {
                self.statement(inner);
            }
        }
        if let Some(else_body) = &if_stmt.else_body {
            for inner in else_body {
                self.statement(inner);
            }
        }
    }

    /// Visit the value that an ordinary or pattern condition evaluates.
    fn condition(&mut self, condition: &Condition) {
        match condition {
            Condition::Expr(expr) => {
                self.expression(expr);
            }
            Condition::Let { value, .. } => {
                self.expression(value);
            }
        }
    }

    /// Record a direct static read when the expression resolved to a local static declaration.
    fn read(&mut self, span: Span) {
        if let Some(target) = self.static_slot(self.info.resolved_identity(span)) {
            self.effects.direct.insert(Effect::Read(target));
        }
    }

    /// Store the exact checked callable declaration, retaining overload and alias selection.
    fn call(&mut self, span: Span) -> bool {
        let Some(identity) = self.info.resolved_identity(span) else {
            return false;
        };
        if identity.origin == *self.origin
            && matches!(
                identity.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
            )
        {
            self.effects.calls.insert(identity.declaration_span);
            true
        } else {
            false
        }
    }

    /// Record the write selected for a named statement target rather than looking the spelling up again.
    fn write_binding(&mut self, name: &str, target: Span, span: Span) {
        if let Some(slot) = self.static_slot(self.info.resolved_write_identity(target, name)) {
            self.effects.direct.insert(Effect::Write(slot, span));
        }
    }

    /// A projected write changes the checked storage root of its place.
    fn write_place(&mut self, expr: &Spanned<Expr>, span: Span) {
        let mut root = expr;
        loop {
            if let Some(slot) = self.static_slot(self.info.resolved_identity(root.span)) {
                self.effects.direct.insert(Effect::Write(slot, span));
                return;
            }
            root = match &root.node {
                Expr::Field(object, _) | Expr::Index(object, _) | Expr::Paren(object) => object,
                _ => return,
            };
        }
    }

    /// Match the canonical identity against the indexed static declarations in this module.
    fn static_slot(&self, identity: Option<&CanonicalSymbolId>) -> Option<usize> {
        let identity = identity?;
        if identity.origin != *self.origin || identity.kind != SemanticSourceTargetKind::Static {
            return None;
        }
        self.statics.get(&identity.declaration_span).copied()
    }
}
