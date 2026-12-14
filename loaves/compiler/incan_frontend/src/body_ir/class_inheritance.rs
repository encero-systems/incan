//! Complete the checked receiver edge with the provider's private implementation closure.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{ClassMethodImplementation, NominalDeclaration};

use super::ContextModules;

/// Private receiver dependencies carry the provider's checked identities, without creating any source bindings in
/// the consumer. Append them to the same edge that transport of public receiver slots already uses.
pub(super) fn include_provider_members(declarations: &mut [NominalDeclaration], context: ContextModules<'_>) {
    if !declarations
        .iter()
        .any(|declaration| declaration.class_inheritance.is_some())
        || !context
            .iter()
            .any(|module| !module.inherited_receiver_bodies.is_empty())
    {
        return;
    }
    let layouts: BTreeMap<_, _> = context
        .iter()
        .flat_map(|module| &module.nominal_declarations)
        .chain(declarations.iter())
        .map(|declaration| (&declaration.canonical, declaration))
        .collect();
    let additions: Vec<_> = declarations
        .iter()
        .enumerate()
        .filter_map(|(index, declaration)| {
            let edge = declaration.class_inheritance.as_ref()?;
            let existing: BTreeSet<_> = edge.methods.iter().map(|member| &member.method).collect();
            let mut current = Some(&edge.parent);
            let mut seen = BTreeSet::new();
            let mut missing = Vec::new();
            while let Some(parent) = current.filter(|parent| seen.insert(*parent)) {
                for provider in context
                    .iter()
                    .filter(|module| !module.inherited_receiver_bodies.is_empty())
                {
                    for body in &provider.inherited_receiver_bodies {
                        let Some(member) = body.canonical.as_ref() else {
                            continue;
                        };
                        if owns(parent, member) && !existing.contains(member) {
                            let implementation = edge
                                .methods
                                .iter()
                                .find(|candidate| {
                                    candidate.method.kind == member.kind
                                        && candidate.method.declaration_name == member.declaration_name
                                })
                                .map_or(member, |candidate| &candidate.implementation);
                            missing.push(ClassMethodImplementation {
                                method: member.clone(),
                                implementation: implementation.clone(),
                            });
                        }
                    }
                }
                current = layouts
                    .get(parent)
                    .and_then(|declaration| declaration.class_inheritance.as_ref())
                    .map(|edge| &edge.parent);
            }
            Some((index, missing))
        })
        .collect();
    for (index, missing) in additions {
        if let Some(edge) = &mut declarations[index].class_inheritance {
            edge.methods.extend(missing);
            edge.methods.sort_by(|left, right| left.method.cmp(&right.method));
        }
    }
}

/// Retain a member under its own checked provider class and declaration span.
fn owns(class: &CanonicalSymbolId, member: &CanonicalSymbolId) -> bool {
    class.origin == member.origin
        && class.declaration_span.start <= member.declaration_span.start
        && member.declaration_span.end <= class.declaration_span.end
}

/// Find a retained call that supplies the declaring receiver to a concrete parent parameter. Read the actual
/// checked argument binding, excluding the method's dispatch receiver, and leave the signature in its own frame.
pub fn retained_receiver_argument_call<E>(
    body: &incan_semantics_core::body_ir::Body,
    mut requires_owner: impl FnMut(&CanonicalSymbolId, usize) -> Result<bool, E>,
) -> Result<Option<incan_semantics_core::HirSourceSpan>, E> {
    let mut result = Ok(None);
    visit_receiver_argument_calls(body, |target, slot, span| {
        if matches!(result, Ok(None)) {
            match requires_owner(target, slot) {
                Ok(false) => {}
                found => result = found.map(|_| Some(span)),
            }
        }
    });
    result
}

/// Visit exact calls that pass a body's receiver to an explicit argument, in checked statement order.
pub fn visit_receiver_argument_calls(
    body: &incan_semantics_core::body_ir::Body,
    mut visit: impl FnMut(&CanonicalSymbolId, usize, incan_semantics_core::HirSourceSpan),
) {
    use incan_semantics_core::body_ir::{CallableTarget, Callee, LocalOrigin, Operand, StatementKind};

    let Some(receiver) = body
        .locals
        .first()
        .filter(|local| matches!(local.origin, LocalOrigin::Receiver { .. }))
    else {
        return;
    };
    super::shared_reads::walk(&body.block.stmts, &mut |statement| {
        let StatementKind::Call { callee, args, .. } = &statement.kind else {
            return;
        };
        let (target, binding, offset) = match callee {
            Callee::Function(CallableTarget::Named(target)) => (&target.canonical, &target.binding, 0),
            Callee::Method(target) => (&target.canonical, &target.binding, 1),
            _ => return,
        };
        let (Some(target), Some(slots)) = (target, binding.slot_arguments()) else {
            return;
        };
        for (argument, binding) in args.iter().skip(offset).zip(slots) {
            let Some(Operand::Place(read)) = argument.as_one() else {
                continue;
            };
            if read.place.local_id() != Some(receiver.id) || !read.place.projection.is_empty() {
                continue;
            }
            visit(target, binding.slot + offset, statement.span);
        }
    });
}
