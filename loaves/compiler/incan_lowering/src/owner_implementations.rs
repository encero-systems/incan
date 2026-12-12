//! One concrete owner's checked implementation of a trait slot, selected from the adopter's implementation records.
//!
//! An adoption is the trait and its type arguments: `Tag[int]` and `Tag[str]` on one adopter are two adoptions with
//! two implementation records, and a call selects one of them by the slot arguments the checker resolved for it.

use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::{
    BodyIrModule, MethodTarget, NominalDeclaration, TraitImplementation, TraitTypeArgument, class_callable_identity,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};

use crate::method_calls::owner_identity;
use crate::traits::receiver_selects_slot_arguments;

/// Select one concrete owner's retained implementation for an instance trait call.
pub fn owner_method_implementation(
    module: &BodyIrModule,
    target: &MethodTarget,
    owner: &PlanType,
) -> Result<SelectedImplementation, String> {
    owner_implementation(
        module,
        target.canonical.as_ref(),
        Some(&target.name),
        target.trait_arguments.as_deref(),
        owner,
    )
}

/// One concrete owner's implementation of a trait call: the implementing body's identity and, when a checked
/// implementation record selected it, the trait arguments of that record's adoption. Two adoptions of one trait whose
/// default fills the slot share the default's identity and differ only in these arguments.
pub struct SelectedImplementation {
    pub identity: CanonicalSymbolId,
    pub adoption: Option<Vec<TraitTypeArgument>>,
}

/// Select the checked implementation record of one concrete owner for a trait slot, at the slot arguments the call
/// selected or, without them, at the adoption the receiver selects.
pub fn owner_implementation(
    module: &BodyIrModule,
    checked: Option<&CanonicalSymbolId>,
    declared_name: Option<&str>,
    trait_arguments: Option<&[IncanType]>,
    owner: &PlanType,
) -> Result<SelectedImplementation, String> {
    let Some(checked) = checked else {
        return Err("unsupported Body IR unproven Method".into());
    };
    let identity = owner_identity(module, owner)?;
    let class = module
        .nominal_declarations
        .iter()
        .find(|declaration| declaration.canonical == identity && declaration.class_inheritance.is_some());
    let ancestor = class.and_then(|declaration| declaration.class_inheritance.as_ref());
    let direct = ancestor.and_then(|edge| edge.methods.iter().find(|entry| &entry.method == checked));
    let canonical = direct.map_or_else(
        || checked.clone(),
        |entry| receiver_implementation(class, &entry.implementation),
    );
    let mut selected: Option<&TraitImplementation> = None;
    let marker_projection = incan_semantics_core::body_ir::callable_slot_owner(checked).is_some()
        && matches!(trait_arguments, Some([IncanType::Function { return_type, .. }])
            if matches!(return_type.as_ref(), IncanType::Generic { base, .. }
                if base == incan_lang::lang::callables::RESULT_PROJECTION));
    for implementation in &module.trait_implementations {
        if implementation.owner != identity || implementation.method != canonical {
            continue;
        }
        let matches = match trait_arguments {
            Some(arguments) if !marker_projection => arguments == implementation.slot_arguments,
            _ => receiver_selects_slot_arguments(module, implementation, owner),
        };
        if !matches {
            continue;
        }
        match selected {
            Some(previous) => {
                if previous.implementation != implementation.implementation
                    || previous.type_arguments != implementation.type_arguments
                {
                    return Err("unsupported Body IR trait method at several instantiations for one receiver".into());
                }
            }
            None => selected = Some(implementation),
        }
    }
    match selected {
        Some(implementation) => {
            let selected = &implementation.implementation;
            let class = class.filter(|_| {
                ancestor.is_some_and(|edge| edge.methods.iter().any(|entry| &entry.implementation == selected))
            });
            Ok(SelectedImplementation {
                identity: receiver_implementation(class, selected),
                adoption: Some(implementation.type_arguments.clone()),
            })
        }
        None => {
            let declared = match declared_name {
                Some(name) if trait_arguments.is_none() && !method_belongs_to_owner(&canonical, &identity) => {
                    declared_owner_method(module, &identity, name)?
                }
                _ => None,
            };
            Ok(SelectedImplementation {
                identity: declared.unwrap_or(canonical),
                adoption: None,
            })
        }
    }
}

/// An inherited body keeps its source identity on a local child and the child's own compiled ABI on a Loaf child.
fn receiver_implementation(class: Option<&NominalDeclaration>, selected: &CanonicalSymbolId) -> CanonicalSymbolId {
    match class {
        Some(declaration) if !declaration.native_item.is_empty() => {
            class_callable_identity(&declaration.canonical, selected)
        }
        _ => selected.clone(),
    }
}

/// Select a retained receiver declaration for a target without checked trait dispatch.
fn declared_owner_method(
    module: &BodyIrModule,
    owner: &CanonicalSymbolId,
    name: &str,
) -> Result<Option<CanonicalSymbolId>, String> {
    let mut selected: Option<&CanonicalSymbolId> = None;
    for body in &module.bodies {
        let Some(identity) = &body.canonical else {
            continue;
        };
        if identity.origin != owner.origin
            || identity.kind != SemanticSourceTargetKind::Method
            || identity.declaration_name != name
            || identity.declaration_span.start < owner.declaration_span.start
            || identity.declaration_span.end > owner.declaration_span.end
        {
            continue;
        }
        match selected {
            Some(previous) => {
                if previous != identity {
                    return Err("unsupported Body IR several declared methods for one receiver slot".into());
                }
            }
            None => selected = Some(identity),
        }
    }
    Ok(selected.cloned())
}

/// Preserve an exact checked overload when its canonical declaration is already inside the receiver owner.
fn method_belongs_to_owner(method: &CanonicalSymbolId, owner: &CanonicalSymbolId) -> bool {
    method.origin == owner.origin
        && method.kind == SemanticSourceTargetKind::Method
        && method.declaration_span.start >= owner.declaration_span.start
        && method.declaration_span.end <= owner.declaration_span.end
}
