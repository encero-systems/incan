//! A closure that a call gives away can close a Rust adapter that no checked frame named.

use incan_semantics_core::body_ir::{
    BodyIrModule, CallableParam, CallableParamDefault, CallableRepresentation, LocalDecl, LocalId, LocalOrigin,
    ScopeId, native_nominal_module, native_opaque_nominal, rust_item_identity,
};
use incan_semantics_core::{
    CanonicalSymbolId, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, function_type, generic,
};

use super::super::prepared_lowering;
use crate::SourceInputs;
use crate::tests::bodies::empty_body;
use crate::type_parameters::Instance;

/// The Rust adapter that the generic frame stores its closure in.
const ADAPTER: &str = "std::iter::FlatMap";

/// The adapter's module, a module with `def chained[F](step: F) -> None`, whose frame holds a `FlatMap[F]`, and a
/// request of it for a closure that takes and returns nothing.
fn modules_and_request() -> Result<([BodyIrModule; 2], Instance), String> {
    let mut body = empty_body("chained");
    body.canonical = Some(CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "chained",
        SemanticSourceTargetKind::Function,
        body.span,
    ));
    body.type_parameters = vec!["F".into()];
    body.callable_representation = Some(CallableRepresentation::default());
    let step = IncanType::TypeVar("F".into());
    let adapted = generic(ADAPTER.into(), vec![step.clone()]);
    for (slot, (ty, origin)) in [
        (step.clone(), LocalOrigin::Parameter),
        (adapted, LocalOrigin::Temporary),
    ]
    .into_iter()
    .enumerate()
    {
        body.locals.push(LocalDecl {
            id: LocalId(u32::try_from(slot).map_err(|error| error.to_string())?),
            name: None,
            identity: None,
            ty,
            inferred_loan: false,
            origin,
            scope: ScopeId(0),
            span: body.span,
        });
    }
    body.params.push(CallableParam {
        local: LocalId(0),
        name: "step".into(),
        ty: step,
        kind: IncanCallableParamKind::Normal,
        span: body.span,
        default: CallableParamDefault::Required,
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    });
    let request = Instance {
        body: body.clone(),
        arguments: vec![function_type(
            Vec::new(),
            IncanType::Primitive(IncanPrimitiveType::Unit),
        )],
        owned_callable_slots: vec![0],
        original_callable: false,
        callable_defaults: Vec::new(),
    };
    let identity = rust_item_identity(ADAPTER).ok_or("the adapter has no identity")?;
    let owner = native_nominal_module(&identity).ok_or("the adapter has no module")?;
    let mut native = BodyIrModule::declarations_only(owner);
    native
        .nominal_declarations
        .push(native_opaque_nominal(&identity, 1).ok_or("the adapter is no Rust type")?);
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies.push(body);
    Ok(([native, module], request))
}

/// The unit gains the closed adapter once, and declares its model at the position that products name.
#[test]
fn an_owned_closure_closes_its_adapter_once() -> Result<(), String> {
    let (modules, request) = modules_and_request()?;
    let inputs = SourceInputs {
        sources: vec![String::new(); 2],
        files: vec!["native.incn".into(), "app.incn".into()],
        ..SourceInputs::default()
    };
    let mut prepared = prepared_lowering(&modules, &inputs.unit(1, "library"), false, Some(&mut Vec::new()))?;
    let known = prepared.context.nominal_declarations.len();
    let lent = Instance {
        owned_callable_slots: Vec::new(),
        ..request.clone()
    };
    assert!(!prepared.retain_late_layouts(&lent)?);
    assert!(!prepared.awaits_models());
    assert!(prepared.retain_late_layouts(&request)?);
    assert!(!prepared.retain_late_layouts(&request)?);
    let added = &prepared.context.nominal_declarations[known..];
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].canonical.declaration_name, "FlatMap");
    assert_eq!(prepared.program.nominals.len(), known + 1);
    prepared.declare_late_models("app.incn", "library")?;
    assert!(!prepared.awaits_models());
    assert_eq!(prepared.inventories.models.len(), known + 1);
    Ok(())
}
