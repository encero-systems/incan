//! Select checked SDK Iterator defaults and their concrete arguments.

use incan_lang::lang::surface::iterator_methods::{IteratorMethodId, as_str as iterator_method_name};
use incan_mir_plan_native::{PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentBinding, ArgumentElement, Body, BodyIrModule, MethodTarget};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolNamespace};

use super::{method_index, owner_identity, receiver_owner};
use crate::callable_calls::checked_type_arguments;
use crate::decls::library_item;
use crate::frame::Builder;
use crate::iterator_methods::standard_protocol as standard_iterator_protocol;
use crate::layout_types::native_source_type;
use crate::plan_indices::table_position;
use crate::sequence_builtins::argument_type;

/// Recover a scalar generic forwarding argument omitted by frozen SDK Self-call facts (#1698).
///
/// Both caller and callee must be authenticated defaults of the standard Iterator protocol. The callee's first
/// ordinary parameter and result name its sole binder. Its actual bound argument must have exactly the primitive
/// carrier of the caller's one already checked generic argument. Binder spellings from the two declarations are never
/// compared, and every remaining argument still passes normal instantiated signature validation.
pub(super) fn sdk_forwarded_type_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    body: &Body,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Vec<IncanType>, String> {
    let closed = checked_type_arguments(builder, &target.type_args)?;
    if !closed.is_empty() || body.type_parameters.len() != 1 || builder.callable_type_arguments.len() != 1 {
        return Ok(closed);
    }
    if body.params.len() < 2 || arguments.len() != body.params.len() || body.canonical != target.canonical {
        return Ok(closed);
    }
    if !iterator_default_pair(module, target.canonical.as_ref(), builder.callable_identity.as_ref()) {
        return Ok(closed);
    }
    match &body.params[1].ty {
        IncanType::TypeVar(name) if *name == body.type_parameters[0] && body.return_type == body.params[1].ty => {}
        _ => return Ok(closed),
    }
    let candidate = builder.callable_type_arguments[0].clone();
    if !matches!(candidate, IncanType::Primitive(_)) {
        return Ok(closed);
    }
    let ArgumentBinding::Resolved {
        arguments: bindings,
        defaulted_slots,
        ..
    } = &target.binding
    else {
        return Ok(closed);
    };
    if !defaulted_slots.is_empty() || bindings.len() + 1 != arguments.len() {
        return Ok(closed);
    }
    let mut position = None;
    for (index, binding) in bindings.iter().enumerate() {
        if binding.slot == 0 {
            if position.is_some() {
                return Ok(closed);
            }
            position = Some(index + 1);
        }
    }
    let Some(position) = position else {
        return Ok(closed);
    };
    let actual = argument_type(builder, arguments, position, span)?;
    let expected = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &candidate,
        &builder.intrinsics,
        "",
    )?;
    if actual != expected {
        return Ok(closed);
    }
    Ok(vec![candidate])
}

/// Whether the selected callee and the calling frame are both member methods declared inside the standard Iterator
/// protocol.
fn iterator_default_pair(
    module: &BodyIrModule,
    selected: Option<&CanonicalSymbolId>,
    caller: Option<&CanonicalSymbolId>,
) -> bool {
    let (Some(selected), Some(caller)) = (selected, caller) else {
        return false;
    };
    if selected.kind != SemanticSourceTargetKind::Method
        || caller.kind != SemanticSourceTargetKind::Method
        || selected.namespace != SymbolNamespace::Member
        || caller.namespace != SymbolNamespace::Member
    {
        return false;
    }
    module.trait_declarations.iter().any(|protocol| {
        standard_iterator_protocol(protocol)
            && selected.origin == protocol.origin
            && caller.origin == protocol.origin
            && protocol.declaration_span.start <= selected.declaration_span.start
            && selected.declaration_span.end <= protocol.declaration_span.end
            && protocol.declaration_span.start <= caller.declaration_span.start
            && caller.declaration_span.end <= protocol.declaration_span.end
    })
}

/// Prefer retained Incan Iterator identity and collection defaults absent from the native SDK trait.
pub(super) fn retained_iterator_default(
    module: &BodyIrModule,
    builder: &Builder,
    target: &MethodTarget,
    receiver: &ArgumentElement,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(identity) = &target.canonical else {
        return Ok(false);
    };
    if identity.kind != SemanticSourceTargetKind::Method || identity.namespace != SymbolNamespace::Member {
        return Ok(false);
    }
    if !matches!(
        target.builtin_iterator(),
        Some(IteratorMethodId::Iter | IteratorMethodId::Collect)
    ) {
        return Ok(false);
    }
    let standard = module.trait_declarations.iter().any(|protocol| {
        standard_iterator_protocol(protocol)
            && protocol.origin == identity.origin
            && protocol.declaration_span.start <= identity.declaration_span.start
            && identity.declaration_span.end <= protocol.declaration_span.end
    });
    if !standard || !target.has_valid_native_trait_selection() {
        return Ok(false);
    }
    receiver_fills_retained_slot(module, target, builder, receiver, span)
}

/// Resolve a builtin opaque-Iterator terminal only through its concrete SDK owner's unique retained default (#1698).
pub(super) fn concrete_iterator_collect(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<MethodTarget, String> {
    if arguments.len() != 1
        || !target.type_args.is_empty()
        || target.loaf_trait.is_some()
        || target.native_trait_delegation.is_some()
    {
        return Err("unsupported Body IR opaque Iterator.collect call contract".into());
    }
    let PlanType::Model(owner, _) = argument_type(builder, arguments, 0, span)? else {
        return Err("unsupported Body IR opaque Iterator.collect without concrete receiver".into());
    };
    let declaration = &module.nominal_declarations[table_position(owner)];
    if library_item(declaration).is_empty() {
        return Err("opaque Iterator.collect requires a standard library owner".into());
    }
    let mut selected = target.clone();
    let mut matches = 0;
    let selected_method = iterator_method_name(IteratorMethodId::Collect);
    for protocol in module
        .trait_declarations
        .iter()
        .filter(|protocol| standard_iterator_protocol(protocol))
    {
        for implementation in &module.trait_implementations {
            let method = &implementation.method;
            if implementation.owner != declaration.canonical
                || method.origin != protocol.origin
                || method.namespace != SymbolNamespace::Member
                || method.kind != SemanticSourceTargetKind::Method
                || method.declaration_name != selected_method
            {
                continue;
            }
            if !(protocol.declaration_span.start <= method.declaration_span.start
                && method.declaration_span.end <= protocol.declaration_span.end)
            {
                continue;
            }
            if implementation.implementation != *method {
                return Err("unsupported Body IR opaque Iterator.collect with a nondefault implementation".into());
            }
            matches += 1;
            selected.canonical = Some(method.clone());
        }
    }
    if matches != 1 || !receiver_fills_retained_slot(module, &selected, builder, &arguments[0], span)? {
        return Err("unsupported Body IR opaque Iterator.collect without one retained standard default".into());
    }
    let index = method_index(module, &selected, builder, &arguments[0], span)?;
    if module.bodies[index].params.len() != 1 {
        return Err("unsupported Body IR opaque Iterator.collect with ordinary parameters".into());
    }
    Ok(selected)
}

/// Prefer an adopter's checked implementation only when its executable body is retained in this program.
pub(super) fn receiver_fills_retained_slot(
    module: &BodyIrModule,
    target: &MethodTarget,
    builder: &Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(owner) = receiver_owner(module, builder, argument, span)? else {
        return Ok(false);
    };
    let identity = owner_identity(module, &owner)?;
    Ok(module.trait_implementations.iter().any(|implementation| {
        implementation.owner == identity
            && Some(&implementation.method) == target.canonical.as_ref()
            && module
                .bodies
                .iter()
                .any(|body| body.canonical.as_ref() == Some(&implementation.implementation))
    }))
}
