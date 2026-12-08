//! Instantiate checked inherited instance bodies while preserving their original source identities.

use std::collections::{BTreeMap, BTreeSet};

use crate::nominal_instances::close_owner_body_at;
use crate::nominal_records::RecordedLayouts;
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, LocalOrigin, NominalDeclaration, Operand, Rvalue, StatementKind,
};

/// Add one concrete receiver frame per inherited implementation after original module validation.
pub fn specialize_classes(
    module: &BodyIrModule,
    declarations: &[NominalDeclaration],
    recorded: &RecordedLayouts,
) -> Result<Vec<Body>, String> {
    if !declarations
        .iter()
        .any(|declaration| declaration.class_inheritance.is_some() && declaration.native_item.is_empty())
    {
        return Ok(Vec::new());
    }
    let mut frames = BTreeMap::<_, Vec<_>>::new();
    for body in module
        .bodies
        .iter()
        .chain(module.inherited_receiver_bodies.iter().map(std::sync::Arc::as_ref))
    {
        if let Some(identity) = body.canonical.as_ref() {
            frames.entry(identity).or_default().push(body);
        }
    }
    let mut result = Vec::new();
    for declaration in declarations {
        if !declaration.native_item.is_empty() {
            continue;
        }
        let Some(inheritance) = &declaration.class_inheritance else {
            continue;
        };
        let receiver = if declaration.native_type_arguments.is_empty() {
            IncanType::Named(declaration.carrier_name())
        } else {
            IncanType::Generic {
                base: declaration.template_carrier_name(),
                args: declaration.native_type_arguments.clone(),
            }
        };
        let mut instantiated = BTreeSet::new();
        for record in &inheritance.methods {
            if !instantiated.insert(&record.implementation) {
                continue;
            }
            let bodies = frames
                .get(&record.implementation)
                .ok_or("unsupported Body IR inherited class implementation without source body")?;
            for body in bodies {
                if owns_member(declaration, &record.implementation) {
                    continue;
                }
                let parameters = match body.locals.first().map(|local| &local.ty) {
                    Some(IncanType::Generic { .. }) => {
                        &module
                            .nominal_declarations
                            .iter()
                            .find(|owner| owns_member(owner, &record.implementation))
                            .ok_or("invalid Body IR inherited method without a declaring template")?
                            .type_parameters[..]
                    }
                    _ => &[][..],
                };
                result.push(instantiate_body(
                    body,
                    &receiver,
                    parameters,
                    &declaration.native_type_arguments,
                    recorded,
                )?);
            }
        }
    }
    Ok(result)
}

/// A checked override runs in the child's own frame, which nominal instantiation already specializes.
fn owns_member(owner: &NominalDeclaration, member: &incan_semantics_core::CanonicalSymbolId) -> bool {
    owner.canonical.origin == member.origin
        && owner.canonical.declaration_span.start <= member.declaration_span.start
        && member.declaration_span.end <= owner.canonical.declaration_span.end
}

/// Retarget the receiver, written `Self` parameters and result, and aliases of those inputs. An explicitly
/// named parent type keeps its original contract.
fn instantiate_body(
    body: &Body,
    receiver: &IncanType,
    parameters: &[String],
    arguments: &[IncanType],
    recorded: &RecordedLayouts,
) -> Result<Body, String> {
    if body.locals.is_empty() || body.params.is_empty() {
        return Err("unsupported Body IR inherited class receiver frame".into());
    }
    if !matches!(body.locals[0].origin, LocalOrigin::Receiver { .. }) {
        return Err("unsupported Body IR inherited class method without instance receiver".into());
    }
    let mut result = if parameters.is_empty() {
        body.clone()
    } else {
        close_owner_body_at(body, parameters, arguments)?
    };
    if result.returned_view.as_ref().is_some_and(|view| {
        view.slot == 0 && view.access != incan_semantics_core::IncanInputAccess::Owned && view.component.is_empty()
    }) && result.return_type == result.params[0].ty
    {
        // A whole-receiver view names the source place's concrete type in the declaring frame.
        result.return_type = receiver.clone();
    } else {
        result.return_type.bind_self_type(receiver);
    }
    result.params[0].ty = receiver.clone();
    let mut aliases = BTreeMap::from([(0, 0)]);
    for parameter in result.params.iter_mut().skip(1) {
        if parameter.ty.bind_self_type(receiver) {
            let local = parameter.local.index();
            result.locals[local].ty = parameter.ty.clone();
            aliases.insert(local, local);
        }
    }
    if let Some(frame) = recorded.namespace_frame(body)? {
        for &(local, source) in &frame.facts.demands.receiver_aliases {
            retain_receiver_alias(body, &mut aliases, local, source);
        }
    } else {
        visit_receiver_aliases(&body.block, &mut |local, source| {
            retain_receiver_alias(body, &mut aliases, local, source);
        });
    }
    result.locals[0].ty = receiver.clone();
    for (local, source) in aliases {
        if local != source {
            result.locals[local].ty = result.locals[source].ty.clone();
        }
    }
    Ok(result)
}

/// Record the ordered local assignments an inherited receiver frame may use to propagate its binding.
pub(crate) fn receiver_alias_edges(body: &Body) -> Vec<(usize, usize)> {
    let mut edges = Vec::new();
    if body
        .locals
        .first()
        .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. }))
    {
        visit_receiver_aliases(&body.block, &mut |local, source| edges.push((local, source)));
    }
    edges
}

/// Retain a selected alias only when both locals prove the same current checked type.
fn retain_receiver_alias(body: &Body, aliases: &mut BTreeMap<usize, usize>, local: usize, source: usize) {
    if let Some(source) = aliases.get(&source).copied()
        && let Some(local) = body.locals.get(local)
        && local.ty == body.locals[source].ty
        && matches!(local.origin, LocalOrigin::UserBinding | LocalOrigin::Temporary)
    {
        aliases.insert(local.id.index(), source);
    }
}

/// Visit local assignments in nested frame blocks, leaving separately owned nested callables alone.
fn visit_receiver_aliases(block: &Block, visit: &mut impl FnMut(usize, usize)) {
    for statement in &block.stmts {
        match &statement.kind {
            StatementKind::Assign {
                place,
                rvalue: Rvalue::Use(Operand::Place(read)),
            } if place.projection.is_empty() && read.place.projection.is_empty() => {
                if let Some(source) = read.place.local_id()
                    && let Some(local) = place.local_id()
                {
                    visit(local.index(), source.index());
                }
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                visit_receiver_aliases(then_block, visit);
                if let Some(block) = else_block {
                    visit_receiver_aliases(block, visit);
                }
            }
            StatementKind::Loop { body: nested } | StatementKind::UnsafeRegion { body: nested, .. } => {
                visit_receiver_aliases(nested, visit);
            }
            StatementKind::Race { arms, .. } => {
                for arm in arms {
                    visit_receiver_aliases(&arm.body, visit);
                }
            }
            _ => {}
        }
    }
}
