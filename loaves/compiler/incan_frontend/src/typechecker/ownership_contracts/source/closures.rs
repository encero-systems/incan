//! Closures bound to a local of an explicit body. Construction copies scalar captures, lends read-only storage,
//! and transfers captures the invocation takes by ownership. A capture through an alias reborrows the original
//! loan. A call uses the retained loans and transfers a consuming environment exactly once. A local partial holds
//! the loans and transfers its checked presets select (`PresetHold`), as a bound method holds its receiver's loan.

use super::super::flow::{ClosureCaptures, InputEvaluation, InvocationArgument};
use super::retained_results::RetainedResult;
use super::{Access, Builder, Event, Loan, LoanId, LoanKind, Path, Root, SemanticSourceTargetKind, Unavailable};
use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::symbols::ResolvedType;
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess};

mod inputs;

/// An invocation uses the closure's retained loans and transfers its environment when the body takes a capture.
pub(super) struct BoundClosure {
    /// Exact lexical body whose checked deferred effects execute at invocation.
    pub(super) expression: Span,
    pub(super) borrowed: Vec<Path>,
    pub(super) consumes_environment: bool,
    /// Cached at construction from the retained capture events; native arguments do not rescan environments.
    pub(super) reusable: bool,
    /// A local bound method has a checked receiver loan to use at every invocation.
    method_receiver: bool,
}

/// Capture events kept until a closure's local or consuming invocation takes ownership.
struct EvaluatedCaptures {
    incoming: Vec<usize>,
    identities: Vec<CanonicalSymbolId>,
    borrowed: Vec<Path>,
    loans: Vec<(CanonicalSymbolId, LoanId)>,
    reads: Vec<(CanonicalSymbolId, usize)>,
    snapshot_candidates: Vec<LoanId>,
    consumes_environment: bool,
}

impl Builder<'_> {
    /// Recognize a method value read from the exact checker-selected instance receiver.
    pub(super) fn bound_method_value(&self, expression: &Spanned<Expr>) -> bool {
        self.checker
            .type_info
            .expressions
            .bound_method_values
            .contains_key(&expression.span)
    }

    /// Bind the environment to its local and retain the capture dependencies through invocation.
    pub(super) fn bind_closure(
        &mut self,
        local: CanonicalSymbolId,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let captured = self.evaluate_closure_captures(closure, false, incoming)?;
        // A bound closure or partial is a loan holder without a written contract (`flow::copied_transfers`).
        self.graph
            .copy_holder_loans
            .extend(captured.loans.iter().map(|(_, loan)| *loan));
        // A bound method and a local partial keep their loans as a stored dependency of the local.
        let method_receiver = self.bound_method_value(closure) || matches!(closure.node, Expr::Partial(_));
        if self.static_effects.is_some() && !method_receiver {
            self.root(&local, closure.span)?;
            self.graph
                .dependent_locals
                .insert(local.clone(), captured.loans.iter().map(|(_, loan)| *loan).collect());
        }
        let mut reusable = false;
        if method_receiver {
            // A bound receiver is a stored dependency. Lexical closure records would require an exclusive
            // capture to be a reborrow of a previously declared local alias.
            self.root(&local, closure.span)?;
            let loans = captured.loans.iter().map(|(_, loan)| *loan).collect::<Vec<_>>();
            // A partial that holds only values of its own has no loan to keep.
            if !loans.is_empty() {
                self.graph.dependent_locals.insert(local.clone(), loans);
            }
        } else {
            let record = ClosureCaptures {
                local: Some(local.clone()),
                captures: captured.identities,
                loans: captured.loans,
                reads: captured.reads,
                snapshot_candidates: captured.snapshot_candidates,
            };
            reusable = self
                .checker
                .type_info
                .reusable_closure(&self.graph, closure.span, &record);
            self.graph.closures.insert(closure.span, record);
        }
        if captured.consumes_environment {
            self.constrained.insert(super::Root::Binding(local.clone()));
        }
        self.closures.insert(
            local,
            BoundClosure {
                expression: closure.span,
                borrowed: captured.borrowed,
                consumes_environment: captured.consumes_environment,
                method_receiver,
                reusable,
            },
        );
        Ok(captured.incoming)
    }

    /// Evaluate a literal's captures for its invocation and retain its checked frame, including a capture-free
    /// frame. Operation coverage uses this record to prove construction without executing the deferred body; Body IR
    /// uses the same captures rather than resolving aliases again in the enclosing frame.
    pub(super) fn inline_closure_input(
        &mut self,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let project_owned_captures = self.prospective;
        let captured = self.evaluate_closure_captures(closure, project_owned_captures, incoming)?;
        if !self.bound_method_value(closure) {
            return Ok(self.record_inline_closure(closure, captured));
        }
        Ok(RetainedResult {
            incoming: captured.incoming,
            loans: captured.loans.iter().map(|(_, loan)| *loan).collect(),
        })
    }

    /// A synchronous builtin callback keeps all of its checked captures until the operation completes, including an
    /// empty environment. The record lets current-source replay authenticate the callback without running its body.
    pub(super) fn builtin_callback_input(
        &mut self,
        closure: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let mut captured = self.evaluate_closure_captures(closure, false, incoming)?;
        // The callback ends with its operation, so none of its loans is replaced by a snapshot.
        captured.snapshot_candidates.clear();
        Ok(self.record_inline_closure(closure, captured))
    }

    /// Move one evaluated environment into its call-bounded proof record, retaining each loan identity once.
    fn record_inline_closure(&mut self, closure: &Spanned<Expr>, captured: EvaluatedCaptures) -> RetainedResult {
        let loans = captured.loans.iter().map(|(_, loan)| *loan).collect();
        self.graph.closures.insert(
            closure.span,
            ClosureCaptures {
                local: None,
                captures: captured.identities,
                loans: captured.loans,
                reads: captured.reads,
                snapshot_candidates: captured.snapshot_candidates,
            },
        );
        RetainedResult {
            incoming: captured.incoming,
            loans,
        }
    }

    /// Validate the loans a returned closure actually retains. The checked Callable result can carry a closure
    /// through either ownership profile, and any local source it borrows ends at the return.
    pub(super) fn return_closure(&mut self, closure: &Spanned<Expr>, incoming: Vec<usize>) -> Result<(), Unavailable> {
        if !self.prospective && !self.bound_method_value(closure) && !self.checker.returns_callable_annotation() {
            return Err(Unavailable {
                span: closure.span,
                reason: "a closure needs a local binding before it is called".into(),
            });
        }
        let result = self.inline_closure_input(closure, incoming)?;
        if self.static_effects.is_some()
            && result.loans.iter().any(|id| {
                self.graph.loans.get(id.0).is_some_and(|loan|
                matches!(&loan.source.root, Root::Binding(root) if root.kind == SemanticSourceTargetKind::Static))
            })
        {
            self.escape_retained_result(result, closure.span)?;
            return Ok(());
        }
        for id in &result.loans {
            let Some(loan) = self.graph.loans.get(id.0) else {
                continue;
            };
            let Root::Binding(owner) = &loan.source.root else {
                continue;
            };
            if owner.kind == SemanticSourceTargetKind::Local {
                let diagnostic = crate::diagnostics::CompileError::type_error(
                    format!(
                        "Cannot return a closure that borrows local storage '{}'",
                        owner.declaration_name
                    ),
                    closure.span,
                )
                .with_stable_code("INCAN-T0126")
                .with_related_span(owner.declaration_span, "this storage ends when the function returns");
                self.view_errors.push(diagnostic);
                return Ok(());
            }
        }
        self.escape_retained_result(result, closure.span)?;
        Ok(())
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

    /// Evaluate captures from the invocation's transfer facts and their source permissions. Only a reusable ordinary
    /// inline value may snapshot a non-Copy capture; consuming results transfer it at construction. Copies preserve
    /// dependencies held inside the value. Thread-bound native storage moves even read-only captures, while a loan or a
    /// nontransferable receiver still requires an independent clone before construction.
    fn evaluate_closure_captures(
        &mut self,
        closure: &Spanned<Expr>,
        project_owned_captures: bool,
        mut incoming: Vec<usize>,
    ) -> Result<EvaluatedCaptures, Unavailable> {
        if self.bound_method_value(closure) {
            return self.evaluate_method_capture(closure, incoming);
        }
        if let Expr::Partial(partial) = &closure.node {
            return self.evaluate_partial_presets(partial, closure.span, incoming);
        }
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
        let transfers = self
            .checker
            .type_info
            .closure_transfers(closure.span)
            .collect::<std::collections::BTreeSet<_>>();
        let mut consumes_environment = false;
        let owns_environment = self.returned_closures.contains(&closure.span)
            || self
                .checker
                .type_info
                .rust
                .closure_storage
                .get(&closure.span)
                .is_some_and(|storage| storage.move_capture && (storage.send || storage.sync));
        for capture in &captures {
            self.require_static_capture_effects(&capture.ty, closure.span)?;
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
            let retained_place = path.through.is_some()
                || self
                    .graph
                    .permissions
                    .get(&path.place.root)
                    .is_some_and(|permission| !permission.transferable);
            let can_snapshot = !retained_place
                && !capture.writes
                && self.checker.is_clone_type(&capture.ty)
                && !self.checker.type_holds_borrow(&capture.ty)
                && !self.checker.type_holds_native_loan(&capture.ty);
            let static_reader = self.static_effects.is_some()
                && self.graph.dependent_locals.contains_key(&identity)
                && (capture.ty.iterator_item_type().is_some()
                    || matches!(&capture.ty,
                    ResolvedType::Generic(name, _) if incan_lang::lang::types::collections::from_str(name)
                        == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator)));
            // Invocation consumes its owned environment even when ordinary capture creation supplied a snapshot.
            let consumes_capture = transfers.contains(&identity) || static_reader;
            consumes_environment |= consumes_capture;
            // Only Copy values remain readable after a consuming capture. Ordinary argument adaptation cannot
            // turn this checked transfer into a hidden clone, even when the capture's type implements Clone.
            let copies_value = !capture.writes
                && (self.copy_value(&capture.ty)
                    || (!consumes_capture && !retained_place && project_owned_captures && can_snapshot));
            let transfers_capture = !self.copy_value(&capture.ty) && (consumes_capture || owns_environment);
            if transfers_capture && retained_place {
                return Err(refuse(&format!(
                    "Callable capture '{}' borrows its source; bind an independent .clone() before constructing the Callable and capture that binding",
                    identity.declaration_name,
                )));
            }
            if copies_value || transfers_capture {
                let access = if transfers_capture {
                    self.constrained.insert(path.place.root.clone());
                    Access::Move
                } else {
                    Access::Read
                };
                let read = Event::Access {
                    place: path.place.clone(),
                    access,
                    through: path.through,
                };
                incoming = self.event(incoming, read, closure.span);
                let Some(read) = incoming.last().copied() else {
                    return Err(refuse("closure capture read has no flow node"));
                };
                reads.push((identity.clone(), read));
            } else {
                let (next, loan) = self.borrow_closure_capture(&path, capture.writes, closure.span, incoming)?;
                incoming = next;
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
            consumes_environment,
        })
    }

    /// Create a capture loan only after proving the source place can supply its checked access.
    fn borrow_closure_capture(
        &mut self,
        path: &Path,
        writes: bool,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, LoanId), Unavailable> {
        if writes
            && !path.through.is_some_and(|parent| {
                self.graph.loans[parent.0].kind == LoanKind::Exclusive && self.graph.loans[parent.0].writable
            })
        {
            return Err(Unavailable {
                span,
                reason: "closure writes through a capture with no writable parent borrow".into(),
            });
        }
        let loan = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: path.place.clone(),
            kind: if writes { LoanKind::Exclusive } else { LoanKind::Shared },
            writable: writes,
            parent: path.through,
            span: span,
        });
        Ok((self.event(incoming, Event::Borrow(loan), span), loan))
    }

    /// Evaluate the bound receiver and use its loan through the decorator call. An independent result carries
    /// no receiver loan to the caller, even if an earlier application in the chain retained it.
    fn evaluate_method_capture(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<EvaluatedCaptures, Unavailable> {
        use incan_semantics_core::body_ir::CallableResultDependency;

        let selected = &self.checker.type_info.expressions.bound_method_values[&expression.span];
        let independent = selected
            .read_decorators
            .iter()
            .any(|application| application.result_dependency == CallableResultDependency::Independent);
        let mut captured = self.evaluate_method_receiver(expression, incoming)?;
        if independent {
            for path in captured.borrowed.drain(..) {
                captured.incoming = self.event(
                    captured.incoming,
                    Event::Access {
                        place: path.place,
                        access: Access::Read,
                        through: path.through,
                    },
                    expression.span,
                );
            }
            captured.loans.clear();
        }
        Ok(captured)
    }

    /// A place lends its receiver to the bound callable. A temporary is evaluated once and transfers into the
    /// bound callable together with any dependencies carried by its value.
    fn evaluate_method_receiver(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<EvaluatedCaptures, Unavailable> {
        let Expr::Field(receiver, _) = &expression.node else {
            return Err(Unavailable {
                span: expression.span,
                reason: "bound method expression has no receiver".into(),
            });
        };
        let selected = &self.checker.type_info.expressions.bound_method_values[&expression.span];
        let mutable = selected.mutable;
        if selected.owned_receiver {
            let result = if let Some(result) = self.retained_result(receiver, incoming.clone(), false)? {
                result
            } else {
                RetainedResult {
                    incoming: self.expression(receiver, incoming, true)?,
                    loans: Vec::new(),
                }
            };
            let mut captured = EvaluatedCaptures {
                incoming: result.incoming,
                identities: Vec::new(),
                borrowed: Vec::new(),
                loans: Vec::new(),
                reads: Vec::new(),
                snapshot_candidates: Vec::new(),
                consumes_environment: false,
            };
            for loan in result.loans {
                let source = &self.graph.loans[loan.0].source;
                let Root::Binding(identity) = &source.root else {
                    continue;
                };
                captured.borrowed.push(Path {
                    place: source.clone(),
                    through: Some(loan),
                });
                captured.loans.push((identity.clone(), loan));
            }
            return Ok(captured);
        }
        let source = self.place(receiver)?;
        let Root::Binding(identity) = &source.place.root else {
            return Err(Unavailable {
                span: receiver.span,
                reason: "bound method requires a checked local receiver".into(),
            });
        };
        let identity = identity.clone();
        let incoming = self.evaluate_place(receiver, incoming)?;
        let loan = self.call_loan(source.clone(), mutable, mutable, expression.span);
        Ok(EvaluatedCaptures {
            incoming: self.event(incoming, Event::Borrow(loan), expression.span),
            identities: vec![identity.clone()],
            borrowed: vec![Path {
                place: source.place,
                through: Some(loan),
            }],
            loans: vec![(identity, loan)],
            reads: Vec::new(),
            snapshot_candidates: Vec::new(),
            consumes_environment: false,
        })
    }

    /// Evaluate a local partial's receiver and presets in source order. A lent place is borrowed through the
    /// partial's last use, shared or exclusive as its hold says; a kept place is moved in, so a later use of it is a
    /// use after a move; every other preset is an ordinary value read or a fresh value the partial owns.
    fn evaluate_partial_presets(
        &mut self,
        partial: &crate::ast::PartialExpr,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<EvaluatedCaptures, Unavailable> {
        use crate::typechecker::type_info::PresetHold;

        let mut captured = EvaluatedCaptures {
            incoming,
            identities: Vec::new(),
            borrowed: Vec::new(),
            loans: Vec::new(),
            reads: Vec::new(),
            snapshot_candidates: Vec::new(),
            consumes_environment: false,
        };
        let receiver = match &partial.target.node {
            Expr::Field(receiver, _) => Some(receiver.as_ref()),
            _ => None,
        };
        let values = receiver.into_iter().chain(partial.args.iter().map(|arg| &arg.value));
        for value in values {
            let hold = self
                .checker
                .type_info
                .expressions
                .local_partial_presets
                .get(&value.span)
                .copied();
            let incoming = std::mem::take(&mut captured.incoming);
            captured.incoming = match hold {
                Some(hold) if hold.lends() => {
                    let exclusive = hold == PresetHold::LentExclusive;
                    self.lend_partial_preset(value, exclusive, span, incoming, &mut captured)?
                }
                Some(_) => match self.optional_place(value)? {
                    Some(source) => {
                        let incoming = self.evaluate_place(value, incoming)?;
                        self.constrained.insert(source.place.root.clone());
                        let moved = Event::Access {
                            place: source.place,
                            access: Access::Move,
                            through: source.through,
                        };
                        self.event(incoming, moved, value.span)
                    }
                    None => self.expression(value, incoming, true)?,
                },
                None => self.expression(value, incoming, false)?,
            };
        }
        Ok(captured)
    }

    /// Whether a local partial borrows its receiver or one of its presets.
    pub(super) fn partial_lends(&self, partial: &crate::ast::PartialExpr) -> bool {
        let presets = &self.checker.type_info.expressions.local_partial_presets;
        let receiver = match &partial.target.node {
            Expr::Field(receiver, _) => Some(receiver.span),
            _ => None,
        };
        receiver
            .into_iter()
            .chain(partial.args.iter().map(|arg| arg.value.span))
            .any(|span| presets.get(&span).is_some_and(|hold| hold.lends()))
    }

    /// Borrow one preset's place for the partial and keep the loan as the partial's dependency.
    fn lend_partial_preset(
        &mut self,
        value: &Spanned<Expr>,
        exclusive: bool,
        span: Span,
        incoming: Vec<usize>,
        captured: &mut EvaluatedCaptures,
    ) -> Result<Vec<usize>, Unavailable> {
        let source = self.place(value)?;
        let Root::Binding(identity) = &source.place.root else {
            return Err(Unavailable {
                span: value.span,
                reason: "a partial preset needs a checked local place".into(),
            });
        };
        let identity = identity.clone();
        let incoming = self.evaluate_place(value, incoming)?;
        let loan = self.call_loan(source.clone(), exclusive, exclusive, span);
        captured.identities.push(identity.clone());
        captured.borrowed.push(Path {
            place: source.place,
            through: Some(loan),
        });
        captured.loans.push((identity, loan));
        Ok(self.event(incoming, Event::Borrow(loan), span))
    }

    /// The closure local an expression names, if it names one: a callee, or an argument passed on.
    pub(super) fn closure_local(&self, expression: &Spanned<Expr>) -> Option<CanonicalSymbolId> {
        if !matches!(expression.node, Expr::Ident(_)) {
            return None;
        }
        let identity = self.checker.type_info.resolved_identity(expression.span)?;
        self.closures.contains_key(identity).then(|| identity.clone())
    }

    /// Select a local bound method before ordinary indirect call projection discards its receiver dependency.
    pub(super) fn bound_method_local(&self, expression: &Spanned<Expr>) -> Option<CanonicalSymbolId> {
        self.closure_local(expression).filter(|identity| {
            self.closures
                .get(identity)
                .is_some_and(|binding| binding.method_receiver)
        })
    }

    /// Evaluate a closure local's Copy or independent arguments, then use the borrow it holds.
    pub(super) fn closure_call(
        &mut self,
        closure: &CanonicalSymbolId,
        callee: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let checker = self.checker;
        let callable = checker.type_info.expr_type(callee.span).or_else(|| {
            checker
                .type_info
                .resolved_write_type(closure.declaration_span, &closure.declaration_name)
        });
        let parameters = match callable.map(|ty| ty.stored_callable_signature().unwrap_or(ty)) {
            Some(ResolvedType::Function(parameters, _)) => parameters.as_slice(),
            _ => {
                return Err(Unavailable {
                    span: callee.span,
                    reason: "a closure call has no checked callable type".into(),
                });
            }
        };
        let mut positional = parameters.iter().filter(|parameter| parameter.kind.accepts_position());
        for argument in arguments {
            let (value, logical_slot) = match argument {
                CallArg::Positional(value) => (value, positional.next()),
                CallArg::Named(name, value) => (
                    value,
                    parameters.iter().find(|parameter| {
                        parameter.kind.accepts_keyword() && parameter.name() == Some(name.node.as_str())
                    }),
                ),
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "a closure call needs checked argument slots".into(),
                    });
                }
            };
            let copy = checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.copy_value(ty));
            if copy {
                incoming = self.expression(value, incoming, false)?;
                continue;
            }
            if logical_slot.is_none_or(|parameter| !parameter.kind.is_fixed() || parameter.is_mut) {
                return Err(Unavailable {
                    span: value.span,
                    reason: "an inferred callable input must have a fixed immutable slot".into(),
                });
            }
            if self.optional_place(value)?.is_some() {
                return Err(Unavailable {
                    span: value.span,
                    reason: "an inferred callable input needs independently owned storage".into(),
                });
            }
            incoming = self.evaluate_independent_callable_argument(value, incoming)?.incoming;
        }
        self.use_closure_captures(closure, span, incoming)
    }

    /// Keep a closure's captured loans live until the call has used them, regardless of how inputs are passed.
    pub(super) fn use_closure_captures(
        &mut self,
        closure: &CanonicalSymbolId,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let Some(binding) = self.closures.get(closure) else {
            return Ok(incoming);
        };
        let expression = binding.expression;
        let borrowed = binding.borrowed.clone();
        let consumes_environment = binding.consumes_environment;
        if self
            .static_deferred
            .is_some_and(|effects| effects.contains_key(&expression))
        {
            incoming = self.static_deferred_effects(expression, span, incoming);
            let dependencies: Vec<_> = borrowed.iter().filter_map(|path| path.through).collect();
            incoming = self.poll_static_environments(&dependencies, span, incoming);
            self.static_lexical_calls.insert(span);
        }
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
        if consumes_environment {
            let place = self.root(closure, span)?;
            incoming = self.event(
                incoming,
                Event::Access {
                    place,
                    access: Access::Move,
                    through: None,
                },
                span,
            );
        }
        Ok(incoming)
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
        if !self.checker.closure_parameter_only_called(callee, slot) || self.closures[closure].consumes_environment {
            return Err(Unavailable {
                span: expression.span,
                reason: "a closure passed to a parameter that may keep it".into(),
            });
        }
        let start_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, expression.span);
        let borrowed = self.closures[closure].borrowed.clone();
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
