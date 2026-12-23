//! Which statics a checked body names, directly or through every source body it calls whose target is known.
//!
//! A static's guard is held while other code runs: a method called on a static, or a Callable argument of a call
//! that changes a static in place. Code that names that static again would lock it a second time on the same
//! thread. This reach is what the compiler refuses; what it cannot see, the runtime's per-thread record catches.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableTarget, Callee, ClosureBody, FormatPart, LocalId, Operand, OwnershipFact, Rvalue,
    Statement, StatementKind, StorageAccess,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::frame_storage_inputs::visit_frame_statements;
use crate::namespace_executable::held_statements;

/// How the reached code uses one static, and the first call path that reaches it.
pub(crate) struct Reached {
    /// The code may change the static, not only read it.
    pub(crate) changes: bool,
    /// The source bodies called on the way, outermost first; empty when the starting code names it itself.
    pub(crate) path: Vec<String>,
}

/// Every static the starting code reaches, keyed by identity.
pub(crate) type Reach = BTreeMap<CanonicalSymbolId, Reached>;

/// One walk over a body and the source bodies it calls; each body is read once per walk.
struct Walk<'a> {
    module: &'a BodyIrModule,
    visited: BTreeSet<CanonicalSymbolId>,
    path: Vec<String>,
    reach: Reach,
}

/// The statics `statements` and `result` of `frame` name, following each known source callee once.
pub(crate) fn statics_reached(
    module: &BodyIrModule,
    frame: &Body,
    statements: &[Statement],
    result: Option<&Operand>,
) -> Reach {
    let mut walk = Walk {
        module,
        visited: BTreeSet::new(),
        path: Vec::new(),
        reach: Reach::new(),
    };
    walk.statements(frame, statements);
    if let Some(result) = result {
        walk.operand(frame, result, false);
    }
    walk.reach
}

/// The statics a source body reaches, the body itself first on every path.
pub(crate) fn body_reach<'a>(module: &'a BodyIrModule, body: &'a Body) -> Reach {
    let mut walk = Walk {
        module,
        visited: BTreeSet::new(),
        path: Vec::new(),
        reach: Reach::new(),
    };
    walk.body(body);
    walk.reach
}

/// Refuse a method called on a static when its body, or a source body it calls, names that static again: the
/// static stays locked while the method runs, so that use would wait for its own thread.
pub(crate) fn refuse_method_reach(
    module: &BodyIrModule,
    method: &Body,
    receiver: &CanonicalSymbolId,
) -> Result<(), String> {
    let reach = body_reach(module, method);
    let Some(reached) = reach.get(receiver) else {
        return Ok(());
    };
    let name = &receiver.declaration_name;
    let used = if reached.changes { "changes" } else { "reads" };
    let through = reached
        .path
        .iter()
        .skip(1)
        .map(|callee| format!(" through `{callee}`"))
        .collect::<String>();
    Err(format!(
        "static `{name}` stays locked while its method `{}` runs, and `{}` {used} `{name}`{through}, which would wait \
         for that lock forever; in a method, use `self`; otherwise take the value into a local first",
        method.name, method.name
    ))
}

/// The checked literal a frame binds `callable` to, when that is its only binding. Copies the literal once; only a
/// call that holds a static's exclusive guard asks.
pub(crate) fn callable_literal(frame: &Body, callable: LocalId) -> Option<Box<ClosureBody>> {
    let mut bindings = 0;
    let mut literal = None;
    let _: Result<(), ()> = visit_frame_statements(&frame.block.stmts, &mut |statement| {
        statement.kind.visit_storage_accesses(|access| {
            if matches!(access, StorageAccess::Destination(place) if place.local_id() == Some(callable)) {
                bindings += 1;
            }
        });
        if let StatementKind::Assign {
            place,
            rvalue: Rvalue::Closure { body, .. },
        } = &statement.kind
            && place.local_id() == Some(callable)
            && place.projection.is_empty()
        {
            literal = Some(body.clone());
        }
        Ok(())
    });
    if bindings == 1 { literal } else { None }
}

impl<'a> Walk<'a> {
    /// Record a use; a change seen later on another path still marks the static as changed.
    fn note(&mut self, identity: &CanonicalSymbolId, changes: bool) {
        let path = &self.path;
        let reached = self.reach.entry(identity.clone()).or_insert_with(|| Reached {
            changes,
            path: path.clone(),
        });
        reached.changes |= changes;
    }

    /// Note the static an operand names, and follow the authored `clone` a copy of a whole model local runs.
    fn operand(&mut self, frame: &Body, operand: &Operand, changes: bool) {
        let Operand::Place(read) = operand else { return };
        if let Some(global) = read.place.global() {
            self.note(&global.identity, changes || read.fact == OwnershipFact::MutBorrow);
        }
        if read.fact == OwnershipFact::Clone {
            self.hooks(frame, operand, &["clone"]);
        }
    }

    /// Follow the authored hooks named `names` on a whole local's model type. A projected place's type is not
    /// resolved here, so its hooks are left to the runtime.
    fn hooks(&mut self, frame: &Body, operand: &Operand, names: &[&str]) {
        let Operand::Place(read) = operand else { return };
        let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
            return;
        };
        let Some(IncanType::Named(owner)) = frame.locals.get(local.index()).map(|local| strip_refs(&local.ty)) else {
            return;
        };
        let module = self.module;
        for body in module.bodies.iter().filter(|body| {
            names.contains(&body.name.as_str())
                && body
                    .params
                    .first()
                    .is_some_and(|receiver| matches!(strip_refs(&receiver.ty), IncanType::Named(name) if name == owner))
        }) {
            self.body(body);
        }
    }

    /// Walk one frame's statements, the literal Callables and generators it builds, and the bodies it calls.
    fn statements(&mut self, frame: &Body, statements: &[Statement]) {
        let _: Result<(), ()> = visit_frame_statements(statements, &mut |statement| {
            let mut operands = Vec::new();
            statement.kind.visit_storage_accesses(|access| match access {
                StorageAccess::Destination(place) => {
                    if let Some(global) = place.global() {
                        self.note(&global.identity, true);
                    }
                }
                StorageAccess::Operand(operand, _) => operands.push(operand),
                StorageAccess::Unsupported => {}
            });
            for operand in operands {
                self.operand(frame, operand, false);
            }
            match &statement.kind {
                StatementKind::Assign {
                    rvalue: Rvalue::Closure { body, .. },
                    ..
                } => {
                    self.statements(frame, &body.stmts);
                    self.operand(frame, &body.result, false);
                }
                StatementKind::Assign {
                    rvalue: Rvalue::Generator { body, .. },
                    ..
                } => self.statements(frame, &body.stmts),
                StatementKind::Assign {
                    rvalue: Rvalue::Format(parts),
                    ..
                } => {
                    for part in parts {
                        if let FormatPart::Expr { operand, .. } = part {
                            self.hooks(frame, operand, &["__str__", "__repr__"]);
                        }
                    }
                }
                StatementKind::Call { callee, .. } => self.callee(callee),
                _ => {}
            }
            Ok(())
        });
    }

    /// Follow every source body with the callee's checked identity. A builtin operation runs no source code; a
    /// Callable value, a body this unit does not hold, or an adopter's override is not seen here.
    fn callee(&mut self, callee: &Callee) {
        let identity = match callee {
            Callee::Function(CallableTarget::Named(target)) if target.builtin.is_none() => target.canonical.as_ref(),
            Callee::Method(target) if !target.has_builtin_selection() => target.canonical.as_ref(),
            _ => None,
        };
        let Some(identity) = identity else { return };
        let module = self.module;
        for body in module
            .bodies
            .iter()
            .filter(|body| body.canonical.as_ref() == Some(identity))
        {
            self.body(body);
        }
    }

    /// Walk a source body once per walk, recording it on the path while inside.
    fn body(&mut self, body: &'a Body) {
        let Some(identity) = body.canonical.as_ref() else {
            return;
        };
        // A body whose statements this unit no longer holds is not seen; the runtime catches what it does.
        let Some(statements) = held_statements(body) else {
            return;
        };
        if !self.visited.insert(identity.clone()) {
            return;
        }
        self.path.push(body.name.clone());
        self.statements(body, statements);
        self.path.pop();
    }
}

/// A type without its reference layers.
fn strip_refs(ty: &IncanType) -> &IncanType {
    match ty {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => strip_refs(inner),
        other => other,
    }
}
