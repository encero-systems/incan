//! Complete the checked receiver edge with what an ancestor of another module or package adds to it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{ClassInheritance, ClassMethodImplementation, NominalDeclaration};

use super::declaration_index::ContextIndex;

/// Complete the receiver edge of each class that extends a class of another module. Checking ends the edge at that
/// class, because its own parent is named in its own module. That class's edge holds the slots which it overrides or
/// inherits, so this class answers each of them with its own implementation of what the parent answers with. A
/// package's private receiver bodies join the same edge under their checked identities, without a source binding here.
pub(super) fn include_provider_members(declarations: &mut [NominalDeclaration], context: ContextIndex<'_>) {
    if !declarations
        .iter()
        .any(|declaration| declaration.class_inheritance.is_some())
    {
        return;
    }
    let own: HashMap<_, _> = declarations
        .iter()
        .map(|declaration| (&declaration.canonical, declaration))
        .collect();
    let additions: Vec<_> = declarations
        .iter()
        .enumerate()
        .filter_map(|(index, declaration)| {
            let edge = declaration.class_inheritance.as_ref()?;
            Some((index, missing_members(edge, &own, context)))
        })
        .collect();
    for (index, missing) in additions {
        if let Some(edge) = &mut declarations[index].class_inheritance
            && !missing.is_empty()
        {
            edge.methods.extend(missing);
            edge.methods.sort_by(|left, right| left.method.cmp(&right.method));
        }
    }
}

/// The receiver slots of a class's ancestors that its checked edge lacks, each with the implementation the class
/// answers with. `own` holds the nominal types of the class's module.
fn missing_members(
    edge: &ClassInheritance,
    own: &HashMap<&CanonicalSymbolId, &NominalDeclaration>,
    context: ContextIndex<'_>,
) -> Vec<ClassMethodImplementation> {
    let checked: BTreeMap<_, _> = edge
        .methods
        .iter()
        .map(|member| (&member.method, &member.implementation))
        .collect();
    let mut missing = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut current = Some(&edge.parent);
    while let Some(parent) = current.filter(|parent| seen.insert(*parent)) {
        let inherited = own
            .get(parent)
            .copied()
            .or_else(|| context.nominal(parent))
            .and_then(|declaration| declaration.class_inheritance.as_ref());
        for member in inherited.into_iter().flat_map(|edge| &edge.methods) {
            if !checked.contains_key(&member.method) {
                let implementation = checked.get(&member.implementation).copied();
                missing
                    .entry(&member.method)
                    .or_insert(implementation.unwrap_or(&member.implementation));
            }
        }
        for member in context.inherited_bodies().filter_map(|body| body.canonical.as_ref()) {
            if owns(parent, member) && !checked.contains_key(member) {
                let implementation = edge.methods.iter().find(|candidate| {
                    candidate.method.kind == member.kind && candidate.method.declaration_name == member.declaration_name
                });
                missing
                    .entry(member)
                    .or_insert(implementation.map_or(member, |candidate| &candidate.implementation));
            }
        }
        current = inherited.map(|edge| &edge.parent);
    }
    missing
        .into_iter()
        .map(|(method, implementation)| ClassMethodImplementation {
            method: method.clone(),
            implementation: implementation.clone(),
        })
        .collect()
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
