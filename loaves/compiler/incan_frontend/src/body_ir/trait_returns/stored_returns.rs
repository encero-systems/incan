use std::collections::BTreeMap;

use super::{CanonicalSymbolId, IncanType, bir};

/// Replace a previously unsupported mixed trait result with one checked owned return carrier.
pub(super) fn retain(body: &mut bir::Body, context: &super::ReturnContext<'_>) -> Option<IncanType> {
    let (name, arguments) = match &body.return_type {
        IncanType::Named(name) => (name, &[][..]),
        IncanType::Generic { base, args } => (base, args.as_slice()),
        _ => return None,
    };
    let trait_identity = body.named_type_identities.get(name)?;
    let target = incan_semantics_core::StoredTraitType {
        declaration: trait_identity.clone().into(),
        arguments: arguments.to_vec(),
    };
    let conversions = checked_returns(body, context, &target)?;
    if conversions.len() < 2 {
        return None;
    }
    let block = std::sync::Arc::make_mut(&mut body.block);
    retain_block(block.scope, &mut block.stmts, &mut body.locals, &target, &conversions);
    Some(IncanType::StoredTrait(Box::new(target)))
}

/// Every reachable value return needs a concrete checked adopter of the identical trait instantiation.
fn checked_returns(
    body: &bir::Body,
    context: &super::ReturnContext<'_>,
    target: &incan_semantics_core::StoredTraitType,
) -> Option<BTreeMap<IncanType, CanonicalSymbolId>> {
    let mut operands = Vec::new();
    super::collect_returns(&body.block.stmts, &mut operands);
    let mut conversions = BTreeMap::new();
    for operand in operands {
        let carrier = super::operand_type(operand?, &body.locals)?;
        let name = match &carrier {
            IncanType::Named(name) | IncanType::Generic { base: name, .. } => name,
            _ => return None,
        };
        let owner = super::retained_return_owner(name, &body.named_type_identities, context.nominals)?;
        if !owner
            .trait_adoptions
            .iter()
            .any(|adoption| adoption.trait_identity == *target.declaration && adoption.arguments == target.arguments)
        {
            return None;
        }
        conversions.insert(carrier, owner.canonical.clone());
    }
    Some(conversions)
}

/// Move each return operand into a fresh trait local in the same scope before returning it.
fn retain_block(
    scope: bir::ScopeId,
    statements: &mut Vec<bir::Statement>,
    locals: &mut Vec<bir::LocalDecl>,
    target: &incan_semantics_core::StoredTraitType,
    conversions: &BTreeMap<IncanType, CanonicalSymbolId>,
) {
    for mut statement in std::mem::take(statements) {
        match &mut statement.kind {
            bir::StatementKind::Return { value: Some(value) } => {
                let adopter = super::operand_type(value, locals).and_then(|ty| {
                    let owner = conversions.get(&ty)?.clone();
                    Some((ty, owner))
                });
                if let Some((adopter_type, adopter)) = adopter
                    && let Ok(index) = u32::try_from(locals.len())
                {
                    let id = bir::LocalId(index);
                    let place = bir::Place::from_local(id);
                    locals.push(bir::LocalDecl {
                        id,
                        name: None,
                        identity: None,
                        ty: IncanType::StoredTrait(Box::new(target.clone())),
                        origin: bir::LocalOrigin::Temporary,
                        scope,
                        span: statement.span,
                    });
                    let moved = std::mem::replace(
                        value,
                        bir::Operand::place(place.clone(), bir::OwnershipFact::Move, true),
                    );
                    statements.push(bir::Statement {
                        kind: bir::StatementKind::Assign {
                            place,
                            rvalue: bir::Rvalue::EraseTrait(Box::new(bir::TraitErasure {
                                value: moved,
                                adopter_type,
                                adopter,
                                target: target.clone(),
                            })),
                        },
                        span: statement.span,
                    });
                }
            }
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                retain_block(then_block.scope, &mut then_block.stmts, locals, target, conversions);
                if let Some(block) = else_block {
                    retain_block(block.scope, &mut block.stmts, locals, target, conversions);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                retain_block(body.scope, &mut body.stmts, locals, target, conversions);
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    retain_block(scope, &mut arm.guard_stmts, locals, target, conversions);
                    retain_block(scope, &mut arm.body_stmts, locals, target, conversions);
                }
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    retain_block(arm.body.scope, &mut arm.body.stmts, locals, target, conversions);
                }
            }
            _ => {}
        }
        statements.push(statement);
    }
}
