//! Closures bound to a local of an explicit body. A closure reads captured Copy values when it is built and borrows
//! every other captured place until its last call. A captured alias or returned view is reborrowed through its own
//! loan, using a writable reborrow only when the checked closure writes through it. Passing a closure to a
//! parameter whose body only calls it lends all retained captures for that call; returning or storing it is refused.

use super::super::flow::{ClosureCaptures, InputEvaluation, InvocationArgument};
use super::retained_results::RetainedResult;
use super::{Access, Builder, Event, Loan, LoanId, LoanKind, Path, Unavailable};
use crate::ast::{CallArg, Expr, ParamKind, Span, Spanned};
use crate::symbols::ResolvedType;
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess};

/// Capture events kept until a closure's local or consuming invocation takes ownership.
struct EvaluatedCaptures {
    incoming: Vec<usize>,
    identities: Vec<CanonicalSymbolId>,
    borrowed: Vec<Path>,
    loans: Vec<(CanonicalSymbolId, LoanId)>,
    reads: Vec<(CanonicalSymbolId, usize)>,
    snapshot_candidates: Vec<LoanId>,
}

impl Builder<'_> {
    /// Bind a closure to a new local: read each captured Copy value, then borrow every other captured place for as
    /// long as the local can still be called.
    pub(super) fn bind_closure(
        &mut self,
        local: CanonicalSymbolId,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let captured = self.evaluate_closure_captures(closure, false, incoming)?;
        let record = ClosureCaptures {
            local: Some(local.clone()),
            captures: captured.identities,
            loans: captured.loans,
            reads: captured.reads,
            snapshot_candidates: captured.snapshot_candidates,
        };
        self.graph.closures.insert(closure.span, record);
        self.closures.insert(local, captured.borrowed);
        Ok(captured.incoming)
    }

    /// Evaluate a literal's captures for its invocation. Preserve exact alias captures for the deferred Body IR
    /// frame, which can read the capture slots but cannot resolve aliases in the enclosing frame.
    pub(super) fn inline_closure_input(
        &mut self,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let project_owned_captures = self.prospective;
        let captured = self.evaluate_closure_captures(closure, project_owned_captures, incoming)?;
        let loans = captured.loans.iter().map(|(_, loan)| *loan).collect();
        if captured
            .identities
            .iter()
            .any(|identity| self.aliases.contains_key(identity))
        {
            self.graph.closures.insert(
                closure.span,
                ClosureCaptures {
                    local: None,
                    captures: captured.identities,
                    loans: captured.loans,
                    reads: captured.reads,
                    snapshot_candidates: Vec::new(),
                },
            );
        }
        Ok(RetainedResult {
            incoming: captured.incoming,
            loans,
        })
    }

    /// Evaluate a closure literal entering independent storage. A capture that retains a loan still needs a
    /// destination that represents that dependency.
    pub(super) fn independent_closure_value(
        &mut self,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let value = self.inline_closure_input(closure, incoming)?;
        if !value.loans.is_empty() {
            return Err(Unavailable {
                span: closure.span,
                reason: "a stored closure needs checked capture dependencies at its destination".into(),
            });
        }
        Ok(value.incoming)
    }

    /// Evaluate checked captures in order. An ordinary inline value may copy a capture into its own environment.
    /// Copies of the outer value still preserve dependencies held inside that value.
    fn evaluate_closure_captures(
        &mut self,
        closure: &Spanned<Expr>,
        project_owned_captures: bool,
        mut incoming: Vec<usize>,
    ) -> Result<EvaluatedCaptures, Unavailable> {
        let refuse = |reason: &str| Unavailable {
            span: closure.span,
            reason: reason.into(),
        };
        let captures = self
            .checker
            .closure_captures(closure.span)
            .ok_or_else(|| refuse("closure has no checked captures"))?
            .to_vec();
        let mut identities = Vec::new();
        let mut borrowed = Vec::new();
        let mut loans = Vec::new();
        let mut reads = Vec::new();
        let mut snapshot_candidates = Vec::new();
        for capture in &captures {
            let identity = capture
                .identity
                .clone()
                .ok_or_else(|| refuse("closure capture has no checked declaration"))?;
            if self.closures.contains_key(&identity) {
                return Err(refuse("a closure capturing another closure"));
            }
            if self.carriers.contains_key(&identity) || self.taken_carriers.contains(&identity) {
                return Err(refuse("a closure capturing a carried result"));
            }
            if let Some(dependencies) = self.graph.dependent_locals.get(&identity).cloned() {
                for dependency in dependencies {
                    let (next, path, loan) = self.carry_dependency(dependency, closure.span, incoming)?;
                    incoming = next;
                    borrowed.push(path);
                    loans.push((identity.clone(), loan));
                }
            }
            let path = match self.aliases.get(&identity) {
                // A borrowed local or returned view is captured as a reborrow of its own loan.
                Some(path) => path.clone(),
                None => Path {
                    place: self.root(&identity, closure.span)?,
                    through: None,
                },
            };
            let retained_place = path.through.is_some() || self.borrowed_inputs.contains(&path.place.root);
            let can_snapshot = !retained_place
                && !capture.writes
                && self.checker.is_clone_type(&capture.ty)
                && !self.checker.type_holds_borrow(&capture.ty)
                && !self.checker.type_holds_native_loan(&capture.ty);
            let copies_value = self.copy_value(&capture.ty) || (project_owned_captures && can_snapshot);
            if copies_value && !retained_place {
                let read = Event::Access {
                    place: path.place.clone(),
                    access: Access::Read,
                    through: path.through,
                };
                incoming = self.event(incoming, read, closure.span);
                let Some(read) = incoming.last().copied() else {
                    return Err(refuse("closure capture read has no flow node"));
                };
                reads.push((identity.clone(), read));
            } else {
                if capture.writes
                    && !path.through.is_some_and(|parent| {
                        self.graph.loans[parent.0].kind == LoanKind::Exclusive && self.graph.loans[parent.0].writable
                    })
                {
                    return Err(refuse(
                        "closure writes through a capture with no writable parent borrow",
                    ));
                }
                let loan = LoanId(self.graph.loans.len());
                self.graph.loans.push(Loan {
                    source: path.place.clone(),
                    kind: if capture.writes {
                        LoanKind::Exclusive
                    } else {
                        LoanKind::Shared
                    },
                    writable: capture.writes,
                    parent: path.through,
                    span: closure.span,
                });
                incoming = self.event(incoming, Event::Borrow(loan), closure.span);
                loans.push((identity.clone(), loan));
                if can_snapshot {
                    snapshot_candidates.push(loan);
                }
                borrowed.push(Path {
                    place: path.place,
                    through: Some(loan),
                });
            }
            identities.push(identity);
        }
        Ok(EvaluatedCaptures {
            incoming,
            identities,
            borrowed,
            loans,
            reads,
            snapshot_candidates,
        })
    }

    /// The closure local an expression names, if it names one: a callee, or an argument passed on.
    pub(super) fn closure_local(&self, expression: &Spanned<Expr>) -> Option<CanonicalSymbolId> {
        if !matches!(expression.node, Expr::Ident(_)) {
            return None;
        }
        let identity = self.checker.type_info.resolved_identity(expression.span)?;
        self.closures.contains_key(identity).then(|| identity.clone())
    }

    /// Evaluate a closure local's Copy or fresh immutable arguments, then use the borrow it holds.
    pub(super) fn closure_call(
        &mut self,
        closure: &CanonicalSymbolId,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let checker = self.checker;
        let parameters = checker
            .capturing_callables
            .origins
            .get(&closure.declaration_span)
            .and_then(|origin| match checker.type_info.expr_type(*origin) {
                Some(ResolvedType::Function(parameters, _)) => Some(parameters.as_slice()),
                _ => None,
            });
        for (position, argument) in arguments.iter().enumerate() {
            let CallArg::Positional(value) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "a closure call needs positional arguments".into(),
                });
            };
            let copy = checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.copy_value(ty));
            if !copy {
                let fresh = if let Some(parameter) = parameters
                    .and_then(|parameters| parameters.get(position))
                    .filter(|parameter| parameter.kind == ParamKind::Normal)
                {
                    self.fresh_ordinary_argument(value, parameter, true)?
                } else {
                    false
                };
                if !fresh {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "a closure call argument needs a Copy value".into(),
                    });
                }
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(self.use_closure_captures(closure, span, incoming))
    }

    /// Keep a closure's captured loans live until the call has used them, regardless of how inputs are passed.
    pub(super) fn use_closure_captures(
        &mut self,
        closure: &CanonicalSymbolId,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Vec<usize> {
        let borrowed = self.closures.get(closure).cloned().unwrap_or_default();
        for path in borrowed {
            incoming = {
                let use_of_borrow = Event::Access {
                    place: path.place,
                    access: Access::Read,
                    through: path.through,
                };
                self.event(incoming, use_of_borrow, span)
            };
        }
        incoming
    }

    /// Pass a closure local to a parameter its callee only calls: use the borrow it holds, then read the closure local
    /// itself, which the callee borrows for the call. A parameter that may keep the closure is refused.
    pub(super) fn closure_argument(
        &mut self,
        closure: &CanonicalSymbolId,
        callee: &CanonicalSymbolId,
        expression: &Spanned<Expr>,
        position: (usize, usize),
        mut incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, InvocationArgument), Unavailable> {
        let (slot, written_position) = position;
        if !self.checker.closure_parameter_only_called(callee, slot) {
            return Err(Unavailable {
                span: expression.span,
                reason: "a closure passed to a parameter that may keep it".into(),
            });
        }
        let start_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, expression.span);
        let borrowed = self.closures.get(closure).cloned().unwrap_or_default();
        for path in borrowed {
            let use_of_borrow = Event::Access {
                place: path.place,
                access: Access::Read,
                through: path.through,
            };
            incoming = self.event(incoming, use_of_borrow, expression.span);
        }
        let place = self.root(closure, expression.span)?;
        let source_node = self.graph.nodes.len();
        let read = Event::Access {
            place: place.clone(),
            access: Access::Read,
            through: None,
        };
        incoming = self.event(incoming, read, expression.span);
        let end_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, expression.span);
        let argument = InvocationArgument {
            span: expression.span,
            slot,
            written_position,
            access: IncanInputAccess::Inferred,
            loan: None,
            source: Some(place),
            dependencies: Vec::new(),
            closed_enum_parameter_observer: false,
            evaluation: InputEvaluation {
                start_node,
                end_node,
                source_node: Some(source_node),
            },
        };
        Ok((incoming, argument))
    }
}
