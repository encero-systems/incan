//! The checked local storage a closed default computation can address, independently of its supplier's body.

use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    CallableParamDefault, DefaultComputation, LocalId, Operand, Rvalue, Statement, StatementKind,
};

use crate::frame_storage_inputs::visit_frame_statements;
use crate::static_matches::pattern_locals;

/// Preserve the supplier's LocalId addressing through the last slot declared by this closed computation. Defaults
/// cannot read callable-local bindings: every nonconstant read names a slot that the computation declares, including
/// nested callable parameters and captures. Later ordinary-body locals therefore never enter a caller's declaration.
pub(crate) fn default_local_count(computation: &DefaultComputation) -> usize {
    let mut count = 0;
    visit_default(computation, &mut |local| {
        count = count.max(local.index().saturating_add(1))
    });
    count
}

/// Visit one default's declarations and result without retaining or copying its checked statements.
fn visit_default(computation: &DefaultComputation, visit: &mut impl FnMut(LocalId)) {
    visit_declarations(&computation.stmts, visit);
    visit_result(&computation.result, visit);
}

/// Include a computation's returned local even when it needs no supporting statements.
fn visit_result(result: &Operand, visit: &mut impl FnMut(LocalId)) {
    if let Operand::Place(read) = result
        && let Some(local) = read.place.local_id()
    {
        visit(local);
    }
}

/// Visit allocation sites in the shared Body IR local namespace. The frame walker owns control-flow recursion;
/// nested closures and generators share the supplier's local table and contribute their own declarations here.
fn visit_declarations(statements: &[Statement], visit: &mut impl FnMut(LocalId)) {
    let _: Result<(), Infallible> = visit_frame_statements(statements, &mut |statement| {
        match &statement.kind {
            StatementKind::Assign { place, rvalue } => {
                if let Some(local) = place.local_id() {
                    visit(local);
                }
                match rvalue {
                    Rvalue::Closure { params, body, .. } => {
                        for parameter in params {
                            visit(parameter.local);
                            if let CallableParamDefault::Source(default) = &parameter.default {
                                visit_default(default, visit);
                            }
                        }
                        for &local in &body.capture_locals {
                            visit(local);
                        }
                        visit_declarations(&body.stmts, visit);
                        visit_result(&body.result, visit);
                    }
                    Rvalue::Generator { body, .. } => {
                        visit(body.source_local);
                        for &local in &body.capture_locals {
                            visit(local);
                        }
                        visit_declarations(&body.stmts, visit);
                    }
                    Rvalue::Match { arms, .. } => {
                        for arm in arms {
                            pattern_locals(&arm.pattern, visit);
                        }
                    }
                    _ => {}
                }
            }
            StatementKind::Call { destination, .. } | StatementKind::Await { destination, .. } => {
                if let Some(local) = destination.as_ref().and_then(|place| place.local_id()) {
                    visit(local);
                }
            }
            StatementKind::Race { destination, arms } => {
                if let Some(local) = destination.as_ref().and_then(|place| place.local_id()) {
                    visit(local);
                }
                for arm in arms {
                    visit(arm.binding);
                }
            }
            StatementKind::TryPropagate { destination, .. } | StatementKind::IterNext { destination, .. } => {
                if let Some(local) = destination.local_id() {
                    visit(local);
                }
            }
            _ => {}
        }
        Ok(())
    });
}
