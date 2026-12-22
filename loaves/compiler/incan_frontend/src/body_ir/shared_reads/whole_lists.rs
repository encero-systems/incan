//! List inputs that a frame hands on whole.
//!
//! A frame takes a list that it only reads as a slice of its caller's list. A slice holds no vector, so an operation
//! that takes a reference to the list itself copies every element of it first: a callable value, a parameter of a
//! type variable's type, and a search for the list in a list of lists. An input that reaches such an operation takes
//! the reference to its caller's list instead, and hands that on (RFC 164). The decision is the parameter's
//! `native_vector` fact, which the frame and all its callers read from the one declaration.

use std::collections::{HashMap, HashSet};

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_semantics_core::{CanonicalSymbolId, IncanCallableParamKind};

use super::{Candidate, Signatures, bir, call_argument_slot, walk, walk_frames};
use crate::body_ir::vector_views::{alias_roots, native_vector};

/// A parameter of a callable, by the callable's identity.
type Slot = (CanonicalSymbolId, usize);

/// What the list inputs of the bodies in one settlement reach.
#[derive(Default)]
struct Demands {
    /// The inputs that need the list itself.
    whole: HashSet<Candidate>,
    /// The inputs that reach a parameter of a callable, whose own need is still open.
    handed: HashMap<Slot, Vec<Candidate>>,
    /// The identity of each input's own parameter.
    slots: HashMap<Candidate, Slot>,
}

/// Mark each list input that reaches an operation on the list itself, directly or through the callables that it is
/// handed to. `eligible` selects the bodies that decide how they take their inputs.
pub(super) fn keep_whole_lists(
    modules: &mut [bir::BodyIrModule],
    signatures: &Signatures,
    candidates: &HashSet<Candidate>,
    eligible: &dyn Fn(usize, &bir::Body) -> bool,
) {
    let mut demands = Demands::default();
    for (module_index, module) in modules.iter().enumerate() {
        for (body_index, body) in module.bodies.iter().enumerate() {
            if eligible(module_index, body) {
                demands.collect((module_index, body_index), body, signatures, candidates);
            }
        }
    }
    for (module, body, parameter) in demands.settle() {
        if let Some(parameter) = modules
            .get_mut(module)
            .and_then(|module| module.bodies.get_mut(body))
            .and_then(|body| body.params.get_mut(parameter))
        {
            parameter.native_vector = true;
        }
    }
}

impl Demands {
    /// Record where the list inputs of one body go, by name, through other names, and through closure captures.
    fn collect(
        &mut self,
        (module_index, body_index): (usize, usize),
        body: &bir::Body,
        signatures: &Signatures,
        candidates: &HashSet<Candidate>,
    ) {
        let inputs = body
            .params
            .iter()
            .enumerate()
            .filter(|(_, parameter)| takes_slice(parameter))
            .map(|(index, parameter)| (parameter.local, (module_index, body_index, index)))
            .collect::<HashMap<_, _>>();
        if inputs.is_empty() {
            return;
        }
        if let Some(identity) = &body.canonical {
            let slots = inputs.values().map(|input| (*input, (identity.clone(), input.2)));
            self.slots.extend(slots);
        }
        let mut frames = Vec::new();
        walk_frames(&body.block.stmts, &mut |statements| frames.push(statements));
        let roots = alias_roots(frames.iter().copied());
        let input = |argument: &bir::ArgumentElement| match argument.as_one() {
            Some(bir::Operand::Place(read)) if read.place.projection.is_empty() => {
                let local = read.place.local_id()?;
                inputs.get(roots.get(&local).unwrap_or(&local)).copied()
            }
            _ => None,
        };
        for statements in frames {
            walk(statements, &mut |statement| {
                let bir::StatementKind::Call { callee, args, .. } = &statement.kind else {
                    return;
                };
                for (index, argument) in args.iter().enumerate() {
                    let Some(input) = input(argument) else { continue };
                    if takes_list_itself(callee, index) {
                        self.whole.insert(input);
                    } else if let Some((identity, _, slot)) = call_argument_slot(callee, index) {
                        if signatures.takes_whole_list(identity, slot, candidates) {
                            self.whole.insert(input);
                        } else {
                            self.handed.entry((identity.clone(), slot)).or_default().push(input);
                        }
                    }
                }
            });
        }
    }

    /// Follow the need for the list itself back through the callables that hand their input on.
    fn settle(mut self) -> HashSet<Candidate> {
        let mut pending = self.whole.iter().copied().collect::<Vec<_>>();
        while let Some(input) = pending.pop() {
            let Some(callers) = self.slots.get(&input).and_then(|slot| self.handed.remove(slot)) else {
                continue;
            };
            pending.extend(callers.into_iter().filter(|caller| self.whole.insert(*caller)));
        }
        self.whole
    }
}

/// Whether a parameter is an ordinary read-only list input, which a frame takes as a slice unless it needs the list.
fn takes_slice(parameter: &bir::CallableParam) -> bool {
    !parameter.mutable
        && !parameter.native_owned
        && !parameter.native_vector
        && parameter.kind == IncanCallableParamKind::Normal
        && native_vector(&parameter.ty)
}

/// Whether a call's argument at `index` is a list that the operation itself reads through a reference to the list: an
/// input of a callable value, or the list that a search in a list of lists looks for.
fn takes_list_itself(callee: &bir::Callee, index: usize) -> bool {
    match callee {
        bir::Callee::Function(bir::CallableTarget::Local(_)) => true,
        bir::Callee::Helper(operation) => *operation == bir::HelperOp::ListContains && index == 1,
        bir::Callee::Method(target) => {
            index == 1
                && matches!(
                    target.builtin_operation(),
                    Some(BuiltinMethodId::List(ListMethodId::Count | ListMethodId::Index))
                )
        }
        _ => false,
    }
}

impl Signatures {
    /// Whether a declaration that a call can select reads a list at `slot` through a reference to the list itself: the
    /// parameter is declared to, or it takes a loan of a type variable's value, whose shared form is that reference.
    fn takes_whole_list(&self, identity: &CanonicalSymbolId, slot: usize, candidates: &HashSet<Candidate>) -> bool {
        self.by_identity.get(identity).is_some_and(|declarations| {
            declarations.iter().any(|declaration| {
                declaration.parameters.get(slot).is_some_and(|parameter| {
                    parameter.whole_list || (parameter.takes_loan(candidates) && !native_vector(&parameter.ty))
                })
            })
        })
    }
}
