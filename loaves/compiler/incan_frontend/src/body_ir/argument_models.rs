//! Retain a forwarding declaration's parameter expansion in its checked frame.

use super::bir;
use crate::symbols::CallableParam;
use crate::typechecker::signature_projections::{
    CheckedArgumentModel, CheckedArgumentModelSource, retained_argument_model_source,
};
use crate::typechecker::{TypeCheckInfo, TypeChecker};

/// Keep one lexical local for the collected model. Specialization replaces its parameter slot with the source slots.
pub(super) fn parameter_expansion(
    facts: &TypeCheckInfo,
    checked: &[CallableParam],
    locals: &[bir::LocalId],
    binders: &[String],
) -> Option<bir::ArgumentParameterExpansion> {
    let [parameter] = checked else { return None };
    if parameter.kind != crate::ast::ParamKind::RestKeyword {
        return None;
    }
    let local = *locals.last()?;
    let callable = TypeChecker::argument_model_callable(&parameter.ty)?;
    let source = retained_argument_model_source(facts, callable, binders)?;
    Some(bir::ArgumentParameterExpansion { model: local, source })
}

/// Freeze a projection's checked signature and the authenticated documentation selected by its caller.
pub(super) fn retained_input(
    model: &CheckedArgumentModel,
    docs: &super::signature_reflection::SourceDocstrings,
) -> bir::ArgumentModelInput {
    use crate::typechecker::signature_reflection::ReflectedDocumentation;
    let (signature, doc) = match &model.source {
        CheckedArgumentModelSource::Closed { signature, doc, .. } => (signature, doc),
        CheckedArgumentModelSource::Inherited { binder, wrapper } => {
            return bir::ArgumentModelInput::Inherited(bir::ArgumentModelInheritance {
                binder: model.binder.clone(),
                source: binder.clone(),
                wrapper: wrapper.clone(),
                derives: model.derives.clone(),
            });
        }
    };
    let doc = match doc {
        ReflectedDocumentation::None => None,
        ReflectedDocumentation::Source(identity) => docs.get(identity),
        ReflectedDocumentation::Published(doc) => Some(doc),
    };
    let descriptions = signature
        .parameters
        .iter()
        .map(|slot| {
            let name = slot.parameter.name.as_deref()?;
            let entry = doc?.params.iter().find(|parameter| parameter.name == name)?;
            Some(entry.description.clone())
        })
        .collect();
    bir::ArgumentModelInput::Closed(bir::ArgumentModelBinding {
        binder: model.binder.clone(),
        signature: signature.clone(),
        descriptions,
        derives: model.derives.clone(),
    })
}

/// Admit one layout per argument model, collecting its checked derives before native planning assigns ordinals.
pub(super) fn argument_model_layouts(
    facts: &TypeCheckInfo,
    docs: &super::signature_reflection::SourceDocstrings,
) -> Vec<bir::NominalDeclaration> {
    let checked = &facts.declarations;
    if checked.argument_model_calls.is_empty() && checked.argument_model_layouts.is_empty() {
        return Vec::new();
    }
    let identities = super::parameter_types::shared_retained_type_identities(facts);
    let mut layouts = std::collections::BTreeMap::new();
    for layout in checked.argument_model_layouts.values() {
        let mut layout = layout.clone();
        layout.named_type_identities = std::sync::Arc::clone(identities);
        layouts.insert(layout.name.clone(), layout);
    }
    for model in checked.argument_model_calls.values().flatten() {
        let bir::ArgumentModelInput::Closed(binding) = retained_input(model, docs) else {
            continue;
        };
        let Ok(next) = binding.signature.nominal(
            std::sync::Arc::clone(identities),
            &binding.descriptions,
            binding.derives,
        ) else {
            continue;
        };
        let retained = layouts.entry(next.name.clone()).or_insert_with(|| next.clone());
        retained.reflection_metadata = next.reflection_metadata;
        let derives = &mut retained.derives;
        for derive in next.derives {
            if !derives.contains(&derive) {
                derives.push(derive);
            }
        }
        derives.sort();
    }
    layouts.into_values().collect()
}
