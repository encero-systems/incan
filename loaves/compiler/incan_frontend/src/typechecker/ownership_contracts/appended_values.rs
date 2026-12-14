//! An append keeps its value, as an `Owned[T]` input does (RFC 164), so it asks the question such an input asks: can
//! the body give this value up here?
//!
//! Expression checking moves a new value into the list and retains the append of a local binding whose type is neither
//! `Copy` nor `Clone`. When the body's statements are all checked, that append moves the binding when the body owns it
//! and nothing can observe the move: a local initialized by a newly owned value, or the payload a match arm binds from
//! one, or a transferred parameter. The binding must be declared on the same pass of every loop around the append,
//! never reassigned or used again,
//! captured by no closure, and viewed by nothing the body keeps. Every other append copies its value, which needs
//! `Clone`, and is refused, naming the later use, the loop that repeats the append, the closure or the view where there
//! is one (#1821, #3894).
//!
//! This walk sees less than the ownership flow that decides an `Owned[T]` input: it does not take a loop item, and
//! it refuses a binding a closure names instead of asking when the closure runs. The flow
//! cannot decide the append yet: it stops at a call on `self` of a trait method declared without a body, which every
//! standard iterator default makes (`self.__next__()`).

use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::{TypeChecker, source::CallableSource};
use crate::ast::{AssignmentStmt, BindingKind, Expr, MatchArm, MatchBody, Span, Spanned, Statement};
use crate::diagnostics::{CompileError, errors};
use crate::symbols::ResolvedType;

/// One append of a local binding whose element type is neither `Copy` nor `Clone`, decided when its body ends.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct AppendedBinding {
    /// The appended name.
    value: Span,
    binding: CanonicalSymbolId,
    /// The element type as the program spells it.
    element: String,
}

/// A statement-level place in a body that the walk below visits.
enum Site<'a> {
    /// An expression statement, a returned value, an assigned value or a match arm's expression.
    Expression(&'a Spanned<Expr>),
    /// An assignment statement.
    Assignment(&'a AssignmentStmt),
    /// A match arm with the subject its pattern binds from.
    Arm {
        subject: &'a Spanned<Expr>,
        arm: &'a MatchArm,
    },
}

impl TypeChecker {
    /// Retain the append at `append` of an ordinary binding or parameter for the end of its body. Other values
    /// cannot use the binding's last-use transfer proof.
    pub(in crate::typechecker) fn retain_appended_binding(
        &mut self,
        append: Span,
        value: &Spanned<Expr>,
        element: &str,
    ) -> bool {
        if !matches!(value.node, Expr::Ident(_)) || self.current_body_identity().is_none() {
            return false;
        }
        let Some(binding) = self
            .type_info
            .resolved_identity(value.span)
            .filter(|binding| {
                matches!(
                    binding.kind,
                    SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
                )
            })
            .cloned()
        else {
            return false;
        };
        let appended = AppendedBinding {
            value: value.span,
            binding,
            element: element.to_string(),
        };
        self.appended_bindings.insert(append, appended);
        true
    }

    /// Move or refuse every append retained while the statements of the callable `body` were checked.
    pub(in crate::typechecker) fn settle_appended_bindings(
        &mut self,
        body: &[Spanned<Statement>],
        callable: Option<CallableSource<'_>>,
    ) {
        for (append, appended) in std::mem::take(&mut self.appended_bindings) {
            if let Some(refusal) = self.appended_binding_refusal(body, callable, append, &appended) {
                self.errors.push(refusal);
            }
        }
    }

    /// The refusal of one retained append, or `None` when the append moves its binding.
    fn appended_binding_refusal(
        &self,
        body: &[Spanned<Statement>],
        callable: Option<CallableSource<'_>>,
        append: Span,
        appended: &AppendedBinding,
    ) -> Option<CompileError> {
        let refused = || errors::list_append_requires_clone(&appended.element, append);
        let name = appended.binding.declaration_name.as_str();
        let declared = appended.binding.declaration_span.start;
        let mut append_loops = None;
        let mut declaration = self
            .owns_append_parameter(callable, &appended.binding)
            .then(|| (true, Vec::new()));
        walk_statements(body, &mut Vec::new(), &mut |site, loops| {
            match site {
                Site::Expression(expression) if expression.span == append => append_loops = Some(loops.to_vec()),
                Site::Assignment(assignment)
                    if assignment.name_span.start == declared && assignment.binding != BindingKind::Reassign =>
                {
                    declaration = Some((self.owns_value(&assignment.value), loops.to_vec()));
                }
                Site::Arm { subject, arm } if arm.pattern.span.start <= declared && declared < arm.pattern.span.end => {
                    declaration = Some((self.owns_value(subject), loops.to_vec()));
                }
                _ => {}
            }
            append_loops.is_some() && declaration.is_some()
        });
        let (Some(append_loops), Some((true, declaration_loops))) = (append_loops, declaration) else {
            return Some(refused());
        };
        if self.binding_written_after_declaration(&appended.binding) {
            return Some(refused());
        }
        if let Some(repeating) = append_loops.get(declaration_loops.len()) {
            return Some(refused().with_related_span(
                *repeating,
                format!("this loop appends '{name}' again on its next pass, but '{name}' is declared outside it"),
            ));
        }
        if let Some(later) = self.use_after_append(append, appended) {
            return Some(refused().with_related_span(later, format!("'{name}' is used again here")));
        }
        if let Some(closure) = self.closure_capturing(appended) {
            return Some(refused().with_related_span(
                closure,
                format!("this closure captures '{name}' and may still run after the append"),
            ));
        }
        self.held_view(body, append, appended).map(|view| {
            refused().with_related_span(
                view,
                format!("this keeps a view of '{name}' that may outlive the append"),
            )
        })
    }

    /// An ordinary immutable input can infer transfer at its final use. Explicit inputs have their own flow proof;
    /// the canonical parameter slot identifies them even when the body binding sees a bare `T`.
    fn owns_append_parameter(&self, callable: Option<CallableSource<'_>>, binding: &CanonicalSymbolId) -> bool {
        if binding.kind != SemanticSourceTargetKind::Parameter {
            return false;
        }
        let (Some(callable), Some(owner)) = (callable, self.current_body_identity()) else {
            return false;
        };
        callable.params().iter().enumerate().any(|(slot, input)| {
            !input.node.is_mut
                && self.type_info.resolved_write_identity(input.span, &input.node.name) == Some(binding)
                && self.callable_parameter_mode(owner, slot).is_none()
        })
    }

    /// A closure that captures the appended binding. Where it is written does not say when it runs, so the append
    /// cannot give the binding up while any closure names it.
    fn closure_capturing(&self, appended: &AppendedBinding) -> Option<Span> {
        self.capturing_callables
            .captures
            .iter()
            .filter(|(_, captures)| {
                captures
                    .iter()
                    .any(|capture| capture.identity.as_ref() == Some(&appended.binding))
            })
            .map(|(span, _)| *span)
            .min_by_key(|span| (span.start, span.end))
    }

    /// A use of the appended binding before the append that may keep a view of it: inside an expression, other than
    /// one holding the append, whose checked type holds a borrow or a native loan, or in the value of a local whose
    /// declared type holds one or that the body declares with an explicit ownership mode.
    fn held_view(&self, body: &[Spanned<Statement>], append: Span, appended: &AppendedBinding) -> Option<Span> {
        let uses = self.earlier_uses(append, appended);
        let holds_view = |ty: &ResolvedType| self.type_holds_borrow(ty) || self.type_holds_native_loan(ty);
        let within = |inner: &Span, outer: &Span| outer.start <= inner.start && inner.end <= outer.end;
        let viewing_expression = self
            .type_info
            .expressions
            .expr_types
            .iter()
            .filter(|(span, ty)| !within(&append, span) && holds_view(ty))
            .filter(|(span, _)| uses.iter().any(|use_| use_ != *span && within(use_, span)))
            .map(|(span, _)| *span)
            .min_by_key(|span| (span.start, span.end));
        if viewing_expression.is_some() {
            return viewing_expression;
        }
        let mut explicit_view = None;
        walk_statements(body, &mut Vec::new(), &mut |site, _| {
            if let Site::Assignment(assignment) = site
                && uses.iter().any(|use_| within(use_, &assignment.value.span))
                && (self
                    .type_info
                    .resolved_write_type(assignment.name_span, &assignment.name)
                    .is_some_and(|ty| holds_view(ty))
                    || self
                        .type_info
                        .resolved_write_identity(assignment.name_span, &assignment.name)
                        .is_some_and(|local| self.type_info.protocols.explicit_local_modes.contains_key(local)))
            {
                explicit_view = Some(assignment.value.span);
            }
            explicit_view.is_some()
        });
        explicit_view
    }

    /// Every use of the appended binding before the append, other than its declaration.
    fn earlier_uses(&self, append: Span, appended: &AppendedBinding) -> Vec<Span> {
        self.type_info
            .references
            .resolved_identities
            .iter()
            .filter(|(span, identity)| {
                **identity == appended.binding
                    && span.start < append.start
                    && span.start != appended.binding.declaration_span.start
            })
            .map(|(span, _)| *span)
            .collect()
    }

    /// Whether `value` provides its own storage. A successful `?` transfers the payload out of the checked Result
    /// before the pattern binds it. A success payload carrying a view still borrows its original storage.
    fn owns_value(&self, value: &Spanned<Expr>) -> bool {
        match &value.node {
            Expr::Paren(inner) => self.owns_value(inner),
            Expr::Try(inner) => self
                .type_info
                .expr_type(inner.span)
                .and_then(ResolvedType::result_ok_type)
                .is_some_and(|ty| {
                    *ty != ResolvedType::Unknown
                        && !self.type_holds_borrow(ty)
                        && !self.type_holds_native_signature_loan(ty)
                }),
            Expr::Call(..) | Expr::MethodCall(..) | Expr::Constructor(..) => {
                self.type_info.expr_type(value.span).is_some_and(|ty| {
                    !matches!(
                        ty,
                        ResolvedType::Ref(_) | ResolvedType::RefMut(_) | ResolvedType::Unknown
                    ) && self.explicit_ownership_value_type(ty).is_none()
                })
            }
            _ => false,
        }
    }

    /// Whether a statement other than the binding's own declaration writes it.
    fn binding_written_after_declaration(&self, binding: &CanonicalSymbolId) -> bool {
        let declared = binding.declaration_span.start;
        self.type_info
            .references
            .resolved_write_identities
            .iter()
            .any(|((span, _), identity)| identity == binding && span.start != declared)
    }

    /// The first use of the appended binding after the append, or inside it other than as the appended value.
    fn use_after_append(&self, append: Span, appended: &AppendedBinding) -> Option<Span> {
        self.type_info
            .references
            .resolved_identities
            .iter()
            .filter(|(span, identity)| {
                **identity == appended.binding
                    && **span != appended.value
                    && span.start >= append.start
                    && span.start != appended.binding.declaration_span.start
            })
            .map(|(span, _)| *span)
            .min_by_key(|span| (span.start, span.end))
    }
}

/// Visit every statement-level site of `body` with the spans of the loops around it, outermost first, until `visit`
/// returns `true`. A site inside any other expression, such as a closure, is not visited.
fn walk_statements<'a>(
    body: &'a [Spanned<Statement>],
    loops: &mut Vec<Span>,
    visit: &mut dyn FnMut(Site<'a>, &[Span]) -> bool,
) -> bool {
    for statement in body {
        let found = match &statement.node {
            Statement::Expr(expression) | Statement::Return(Some(expression)) => {
                walk_expression(expression, loops, visit)
            }
            Statement::Assignment(assignment) => {
                visit(Site::Assignment(assignment), loops) || walk_expression(&assignment.value, loops, visit)
            }
            Statement::If(branch) => {
                walk_statements(&branch.then_body, loops, visit)
                    || branch
                        .elif_branches
                        .iter()
                        .any(|(_, body)| walk_statements(body, loops, visit))
                    || branch
                        .else_body
                        .as_deref()
                        .is_some_and(|body| walk_statements(body, loops, visit))
            }
            Statement::While(loop_) => walk_loop(statement.span, &loop_.body, loops, visit),
            Statement::Loop(loop_) => walk_loop(statement.span, &loop_.body, loops, visit),
            Statement::For(loop_) => walk_loop(statement.span, &loop_.body, loops, visit),
            Statement::Unsafe(block) => walk_statements(&block.body, loops, visit),
            Statement::VocabBlock(block) => walk_statements(&block.body, loops, visit),
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

/// Visit a loop's body with the loop's span added to the loops around it.
fn walk_loop<'a>(
    span: Span,
    body: &'a [Spanned<Statement>],
    loops: &mut Vec<Span>,
    visit: &mut dyn FnMut(Site<'a>, &[Span]) -> bool,
) -> bool {
    loops.push(span);
    let found = walk_statements(body, loops, visit);
    loops.pop();
    found
}

/// Visit a statement-level expression and, for a match, each arm and the arm's body.
fn walk_expression<'a>(
    expression: &'a Spanned<Expr>,
    loops: &mut Vec<Span>,
    visit: &mut dyn FnMut(Site<'a>, &[Span]) -> bool,
) -> bool {
    if visit(Site::Expression(expression), loops) {
        return true;
    }
    let Expr::Match(subject, arms) = &expression.node else {
        return false;
    };
    for arm in arms {
        let found = visit(
            Site::Arm {
                subject,
                arm: &arm.node,
            },
            loops,
        ) || match &arm.node.body {
            MatchBody::Expr(value) => walk_expression(value, loops, visit),
            MatchBody::Block(body) => walk_statements(body, loops, visit),
        };
        if found {
            return true;
        }
    }
    false
}
