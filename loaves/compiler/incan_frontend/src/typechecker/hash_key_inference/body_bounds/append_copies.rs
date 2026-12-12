//! Source witnesses for append copies needed in a callable signature before checking its body.

use std::collections::{BTreeSet, HashMap};

use incan_lang::lang::surface::methods::list_methods::{self, ListMethodId};
use incan_lang::lang::types::collections::CollectionTypeId;

use super::{Binder, BodyScan, Capability, collection_type_id};
use crate::ast::{
    AssignmentStmt, BindingKind, CallArg, Condition, DictEntry, Expr, ListEntry, Pattern, PatternArg, Spanned,
    Statement, Type,
};
use crate::symbols::ResolvedType;

#[derive(Clone, Copy)]
struct Binding {
    id: usize,
    list_element: Option<Binder>,
    loop_depth: usize,
    reassigned: bool,
}

struct AppendCopies<'source, 'scan, 'check, 'target> {
    scan: &'scan BodyScan<'check, 'target>,
    bindings: HashMap<&'source str, Binding>,
    shadows: Vec<(&'source str, Option<Binding>)>,
    pending: HashMap<usize, BTreeSet<Binder>>,
    required: BTreeSet<Binder>,
    next_id: usize,
    loop_depth: usize,
}

impl BodyScan<'_, '_> {
    /// Retain the callable's witnessed copies without treating a last-use append as a copy. Source binding
    /// identities distinguish same-spelled values in different blocks. Checking still decides each actual transfer.
    pub(in crate::typechecker::hash_key_inference) fn observe_append_copies(&mut self) {
        let target = &self.targets[self.index];
        let mut copies = AppendCopies {
            scan: self,
            bindings: HashMap::new(),
            shadows: Vec::new(),
            pending: HashMap::new(),
            required: BTreeSet::new(),
            next_id: 0,
            loop_depth: 0,
        };
        for (name, _, ty) in &target.params {
            let element = match ty {
                ResolvedType::Generic(base, items) if collection_type_id(base) == Some(CollectionTypeId::List) => {
                    items.first().and_then(|item| copies.scan.binder(item))
                }
                _ => None,
            };
            copies.bind(name, element);
        }
        copies.statements(target.body);
        let required = copies.required;
        self.bounds
            .direct
            .extend(required.into_iter().map(|binder| (binder, Capability::Clone)));
    }
}

impl<'source> AppendCopies<'source, '_, '_, '_> {
    /// Give a declaration its own liveness slot and remember the visible binding that a block must restore.
    fn bind(&mut self, name: &'source str, list_element: Option<Binder>) {
        let binding = Binding {
            id: self.next_id,
            list_element,
            loop_depth: self.loop_depth,
            reassigned: false,
        };
        self.next_id += 1;
        self.shadows.push((name, self.bindings.insert(name, binding)));
    }

    /// After a binding is read again, all earlier appends of that binding require their list element to be Clone.
    fn read(&mut self, name: &str) {
        if let Some(binding) = self.bindings.get(name)
            && let Some(pending) = self.pending.remove(&binding.id)
        {
            self.required.extend(pending);
        }
    }

    /// Visit source statements in their checked order, restoring lexical names as each child block ends.
    fn statements(&mut self, body: &'source [Spanned<Statement>]) {
        for statement in body {
            match &statement.node {
                Statement::Assignment(assignment) => self.assignment(assignment),
                Statement::Expr(value) | Statement::Return(Some(value)) | Statement::Break(Some(value)) => {
                    self.expression(&value.node)
                }
                Statement::If(branch) => {
                    let binding = self.condition(&branch.condition);
                    self.block(&branch.then_body, binding, false);
                    for (condition, body) in &branch.elif_branches {
                        let binding = self.condition(condition);
                        self.block(body, binding, false);
                    }
                    if let Some(body) = &branch.else_body {
                        self.block(body, None, false);
                    }
                }
                Statement::For(loop_) => {
                    self.expression(&loop_.iter.node);
                    self.block(&loop_.body, Some(&loop_.pattern.node), true);
                }
                Statement::While(loop_) => {
                    let binding = self.condition(&loop_.condition);
                    self.block(&loop_.body, binding, true);
                }
                Statement::Loop(loop_) => self.block(&loop_.body, None, true),
                Statement::Unsafe(block) => self.statements(&block.body),
                Statement::TupleUnpack(assignment) => {
                    self.expression(&assignment.value.node);
                    for name in &assignment.names {
                        self.write(name, assignment.binding, None);
                    }
                }
                Statement::ChainedAssignment(assignment) => {
                    self.expression(&assignment.value.node);
                    let element = self.list_element(&assignment.value.node);
                    for name in &assignment.targets {
                        self.write(name, assignment.binding, element);
                    }
                }
                Statement::CompoundAssignment(assignment) => {
                    self.expression(&assignment.value.node);
                    self.write(&assignment.name, BindingKind::Reassign, None);
                }
                Statement::FieldAssignment(assignment) => {
                    self.expression(&assignment.object.node);
                    self.expression(&assignment.value.node);
                }
                Statement::IndexAssignment(assignment) => {
                    self.expression(&assignment.object.node);
                    self.expression(&assignment.index.node);
                    self.expression(&assignment.value.node);
                }
                _ => {}
            }
        }
    }

    /// A declaration can prove the list's element binder directly or transfer the known type of an existing name.
    fn assignment(&mut self, assignment: &'source AssignmentStmt) {
        self.expression(&assignment.value.node);
        let element = match assignment.ty.as_ref().map(|ty| &ty.node) {
            Some(Type::Generic(list, items)) if collection_type_id(list) == Some(CollectionTypeId::List) => {
                match items.as_slice() {
                    [item] => match &item.node {
                        Type::Simple(name) => self.scan.targets[self.scan.index]
                            .body_binders()
                            .position(|param| &param.name == name)
                            .map(|index| (self.scan.index, index)),
                        _ => None,
                    },
                    _ => None,
                }
            }
            Some(_) => None,
            None => self.list_element(&assignment.value.node),
        };
        self.write(&assignment.name, assignment.binding, element);
    }

    /// A bare reassignment keeps the declaration identity. Its earlier or later append cannot transfer the binding.
    fn write(&mut self, name: &'source str, kind: BindingKind, list_element: Option<Binder>) {
        if !matches!(kind, BindingKind::Let | BindingKind::Mutable) && self.bindings.contains_key(name) {
            self.read(name);
            if let Some(binding) = self.bindings.get_mut(name) {
                binding.reassigned = true;
            }
        } else {
            self.bind(name, list_element);
        }
    }

    /// Conditions read in the enclosing scope and introduce pattern names only inside the successful block.
    fn condition(&mut self, condition: &'source Condition) -> Option<&'source Pattern> {
        match condition {
            Condition::Expr(value) => {
                self.expression(&value.node);
                None
            }
            Condition::Let { pattern, value } => {
                self.expression(&value.node);
                Some(&pattern.node)
            }
        }
    }

    /// Retain lexical names until the block ends. Loop depth detects appends that can repeat on an outer binding.
    fn block(&mut self, body: &'source [Spanned<Statement>], pattern: Option<&'source Pattern>, repeats: bool) {
        let start = self.shadows.len();
        self.loop_depth += usize::from(repeats);
        if let Some(pattern) = pattern {
            self.bind_pattern(pattern);
        }
        self.statements(body);
        self.loop_depth -= usize::from(repeats);
        while self.shadows.len() > start {
            if let Some((name, previous)) = self.shadows.pop() {
                if let Some(exiting) = self.bindings.remove(name) {
                    self.pending.remove(&exiting.id);
                }
                if let Some(previous) = previous {
                    self.bindings.insert(name, previous);
                }
            }
        }
    }

    /// Shadow the names introduced by a condition or loop without guessing the types of their payloads.
    fn bind_pattern(&mut self, pattern: &'source Pattern) {
        match pattern {
            Pattern::Binding(name) | Pattern::MutBinding(name) => self.bind(name, None),
            Pattern::Group(pattern) => self.bind_pattern(&pattern.node),
            Pattern::Tuple(patterns) => {
                for pattern in patterns {
                    self.bind_pattern(&pattern.node);
                }
            }
            Pattern::Or(patterns) => {
                if let Some(alternative) = patterns.first() {
                    self.bind_pattern(&alternative.node);
                }
            }
            Pattern::Constructor(_, fields) => {
                for field in fields {
                    let (PatternArg::Positional(pattern) | PatternArg::Named(_, pattern)) = field;
                    self.bind_pattern(&pattern.node);
                }
            }
            _ => {}
        }
    }

    /// Find a list element from its current source binding, independent of same-spelled bindings in other blocks.
    fn list_element(&self, receiver: &Expr) -> Option<Binder> {
        match receiver {
            Expr::Ident(name) => self.bindings.get(name.as_str())?.list_element,
            Expr::Paren(inner) => self.list_element(&inner.node),
            _ => None,
        }
    }

    /// Read expression children before the append, so the append's own argument never counts as a later use.
    fn expression(&mut self, expression: &Expr) {
        match expression {
            Expr::Ident(name) => self.read(name),
            Expr::Paren(inner) | Expr::Try(inner) | Expr::Field(inner, _) | Expr::Unary(_, inner) => {
                self.expression(&inner.node)
            }
            Expr::Binary(left, _, right) | Expr::Index(left, right) => {
                self.expression(&left.node);
                self.expression(&right.node);
            }
            Expr::Call(receiver, _, args) | Expr::MethodCall(receiver, _, _, args) => {
                self.expression(&receiver.node);
                for arg in args {
                    let value = match arg {
                        CallArg::Positional(value)
                        | CallArg::Named(_, value)
                        | CallArg::PositionalUnpack(value)
                        | CallArg::KeywordUnpack(value) => value,
                    };
                    self.expression(&value.node);
                }
                self.record_append(expression);
            }
            Expr::Tuple(values) | Expr::Set(values) => {
                for value in values {
                    self.expression(&value.node);
                }
            }
            Expr::List(values) => {
                for (ListEntry::Element(value) | ListEntry::Spread(value)) in values {
                    self.expression(&value.node);
                }
            }
            Expr::Dict(values) => {
                for entry in values {
                    match entry {
                        DictEntry::Pair(key, value) => {
                            self.expression(&key.node);
                            self.expression(&value.node);
                        }
                        DictEntry::Spread(value) => self.expression(&value.node),
                    }
                }
            }
            _ => {}
        }
    }

    /// An existing place copies immediately when retained across a loop or reassignment. Otherwise keep its
    /// append pending until a later read establishes that it cannot transfer the binding.
    fn record_append(&mut self, expression: &Expr) {
        let Expr::MethodCall(receiver, method, _, args) = expression else {
            return;
        };
        let [CallArg::Positional(value) | CallArg::Named(_, value)] = args.as_slice() else {
            return;
        };
        if list_methods::from_str(method) != Some(ListMethodId::Append) {
            return;
        }
        let Some(element) = self.list_element(&receiver.node) else {
            return;
        };
        match &value.node {
            Expr::Ident(name) => {
                let Some(binding) = self.bindings.get(name.as_str()) else {
                    return;
                };
                if binding.loop_depth < self.loop_depth || binding.reassigned {
                    self.required.insert(element);
                } else {
                    self.pending.entry(binding.id).or_default().insert(element);
                }
            }
            Expr::Field(..) | Expr::Index(..) => {
                self.required.insert(element);
            }
            _ => {}
        }
    }
}
