//! Project an admitted ownership transfer into a canonical source trait's stored representation.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, StoredTraitType};

use crate::symbols::ResolvedType;

use super::{BodyBuilder, TypeCheckInfo, ast, bir, parameter_types};

/// Use the checker's declaration binding for a nominal destination or source, including qualified Loaf references.
fn identity_for_type<'a>(
    facts: &'a TypeCheckInfo,
    ty: &ResolvedType,
    accepts: impl Fn(&CanonicalSymbolId) -> bool,
) -> Option<&'a CanonicalSymbolId> {
    let (ResolvedType::Named(name) | ResolvedType::Generic(name, _)) = ty else {
        return None;
    };
    [
        facts.declarations.named_type_identities.get(name),
        facts
            .qualified_type_reference(name)
            .map(|reference| &reference.identity),
        facts.resolved_import_identity(name),
    ]
    .into_iter()
    .flatten()
    .find(|identity| accepts(identity))
    .or_else(|| {
        let mut local = facts
            .declarations
            .declaration_identities
            .values()
            .filter(|identity| &identity.declaration_name == name && accepts(identity));
        local.next().filter(|_| local.next().is_none())
    })
}

/// Project a trait and its checked arguments only where the caller owns the value.
pub(super) fn storage_type(ty: &ResolvedType, facts: &TypeCheckInfo, parameters: &[String]) -> Option<IncanType> {
    if let ResolvedType::Generic(name, arguments) = ty
        && collections::from_str(name) == Some(CollectionTypeId::List)
        && let [element] = arguments.as_slice()
    {
        let element = storage_type(element, facts, parameters)?;
        return Some(IncanType::builtin_collection(CollectionTypeId::List, vec![element]));
    }
    let declaration = identity_for_type(facts, ty, |identity| identity.kind == SemanticSourceTargetKind::Trait)?;
    let arguments = match ty {
        ResolvedType::Generic(_, types) => types
            .iter()
            .map(|ty| parameter_types::checked_parameter_type(ty, facts, parameters))
            .collect(),
        _ => Vec::new(),
    };
    Some(IncanType::StoredTrait(Box::new(StoredTraitType {
        declaration: declaration.clone().into(),
        arguments,
    })))
}

/// Project the stored trait's declaration before it acquires a concrete native adopter.
pub(super) fn interfaces(facts: &TypeCheckInfo) -> Vec<bir::StoredTraitInterface> {
    let mut interfaces = Vec::new();
    for (checked, methods) in &facts.traits.stored_interfaces {
        let Some(IncanType::StoredTrait(ty)) = storage_type(checked, facts, &[]) else {
            continue;
        };
        let methods = methods
            .iter()
            .map(|(arguments, method)| {
                let canonical = method.identity.clone()?;
                let inputs = method
                    .params
                    .iter()
                    .map(|parameter| {
                        let mut input = crate::typechecker::semantic_callable_param_from_resolved(parameter);
                        input.ty = parameter_types::checked_parameter_type(&parameter.ty, facts, &[]);
                        input
                    })
                    .collect();
                Some(bir::StoredTraitMethod {
                    canonical,
                    trait_arguments: arguments
                        .iter()
                        .map(|argument| parameter_types::checked_parameter_type(argument, facts, &[]))
                        .collect(),
                    mutable: method.receiver? == ast::Receiver::Mutable,
                    inputs,
                    output: parameter_types::checked_parameter_type(&method.return_type, facts, &[]),
                    is_async: method.is_async,
                })
            })
            .collect::<Option<Vec<_>>>();
        if let Some(mut methods) = methods {
            methods.sort_by(|left, right| left.canonical.cmp(&right.canonical));
            methods.dedup();
            interfaces.push(bir::StoredTraitInterface { ty: *ty, methods });
        }
    }
    interfaces.sort_by(|left, right| left.ty.cmp(&right.ty));
    interfaces.dedup();
    interfaces
}

impl BodyBuilder<'_, '_> {
    /// Lower the checker's compatible destination and move the adopter once into the resulting owned value.
    pub(super) fn lower_trait_erasure(
        &mut self,
        expr: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let destination = self.type_info.value_destination_type(expr.span)?;
        let IncanType::StoredTrait(target) = storage_type(destination, self.type_info, &self.type_parameters)? else {
            return None;
        };
        let actual = self.type_info.expr_type(expr.span)?;
        let adopter = identity_for_type(self.type_info, actual, |identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Model
                    | SemanticSourceTargetKind::Class
                    | SemanticSourceTargetKind::Enum
                    | SemanticSourceTargetKind::Newtype
            )
        })?;
        let adopter = adopter.clone();
        let adopter_type = self.resolve_ty(expr.span);
        let value = self.lower_expression_form(expr, scope, span, out);
        let value = self.owned_parameter_operand(expr, value);
        let erasure = bir::TraitErasure {
            value,
            adopter_type,
            adopter,
            target: (*target).clone(),
        };
        Some(self.push_assign_temp(
            bir::Rvalue::EraseTrait(Box::new(erasure)),
            IncanType::StoredTrait(target),
            scope,
            span,
            out,
        ))
    }
}
