//! A Rust runtime publishes no governed bodies: its generic calls and its async functions stay native externals.

use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, CalleeKind, EnumDeclaration, ExternalFunction, Function, FunctionSlot, ListLeaf, Local, PlanType,
    source_span,
};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParam, CallableParamDefault, Constant, LocalDecl, LocalId, LocalOrigin, Operand,
    RuntimeCallableBinding, Statement, StatementKind,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, SymbolOrigin,
};

use crate::body_index::body_index;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::NominalInstance;
use crate::program_context::synthetic_program_context;
use crate::runtime_calls::{
    GovernedFrames, RuntimeInventories, RuntimeRedirects, retain_runtime_instances, runtime_redirects,
};
use crate::tests::bodies::empty_body;
use crate::type_parameters::Instance;

/// The unit's inventories after runtime retention of a declarations-only module with no runtime bodies.
struct Retained {
    functions: Vec<FunctionSlot>,
    externals: Vec<ExternalFunction>,
    instances: Vec<Instance>,
    redirects: RuntimeRedirects,
}

/// Retain the selected runtime calls against an exact checked declaration roster.
fn retain(
    mut module: BodyIrModule,
    functions: Vec<Function>,
    externals: Vec<ExternalFunction>,
) -> Result<Retained, String> {
    let constructors = ConstructorIndex::default();
    let templates = BodyIrModule::declarations_only("main".into());
    let mut program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    program.body_indices = body_index(&module);
    let mut retained = Retained {
        functions: functions.into_iter().map(FunctionSlot::from).collect(),
        externals,
        instances: Vec::new(),
        redirects: runtime_redirects(),
    };
    let mut nominal_instances: Vec<NominalInstance> = Vec::new();
    let mut intrinsics: Vec<EnumDeclaration> = Vec::new();
    let mut unions: Vec<IncanType> = Vec::new();
    let frames = GovernedFrames {
        template_constructors: &constructors,
        templates: &templates,
        program: &mut program,
        nominal_instances: &mut nominal_instances,
        instances: &mut retained.instances,
    };
    let mut index = crate::frame_instances::ExternalIndex::default();
    let inventories = RuntimeInventories {
        functions: &mut retained.functions,
        externals: crate::frame_instances::ExternalBatch {
            values: &mut retained.externals,
            index: &mut index,
        },
        intrinsics: &mut intrinsics,
        unions: &mut unions,
    };
    retain_runtime_instances(&mut module, frames, inventories, &mut retained.redirects)?;
    Ok(retained)
}

/// `append_list[int]` keeps its exact external signature; nothing is redirected to a planned instance.
#[test]
fn generic_rust_runtime_call_stays_a_native_instantiated_external() -> Result<(), String> {
    let external = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::append_list".into(),
        type_arguments: vec![PlanType::Int],
        parameters: vec![PlanType::ListMutRef(ListLeaf::Int, 1), PlanType::Int],
        return_type: PlanType::Unit,
        span: source_span("main.incn", 1, 1),
    };
    let retained = retain(
        BodyIrModule::declarations_only("main".into()),
        Vec::new(),
        vec![external.clone()],
    )?;
    assert_eq!(
        retained.externals,
        [external],
        "the native generic runtime call lost its external"
    );
    assert!(
        retained.redirects.bindings.is_empty(),
        "a native generic runtime call was redirected"
    );
    assert!(
        retained.instances.is_empty() && retained.redirects.missing.is_empty(),
        "a native generic runtime call requested a body"
    );
    Ok(())
}

/// `race_pair`'s boxing shim keeps the native async function as its callee when no coroutine body is published.
#[test]
fn rust_runtime_async_function_stays_the_native_future_callee() -> Result<(), String> {
    let span = source_span("main.incn", 1, 1);
    let future = PlanType::Future(vec![PlanType::Int]);
    let types = vec![
        PlanType::Int,
        PlanType::Int,
        PlanType::Int,
        future.clone(),
        future.clone(),
    ];
    let callee = Callee {
        kind: CalleeKind::Instantiated("incan_native_runtime::race_pair".into(), types),
        span: span.clone(),
    };
    let locals = vec![Local {
        ty: future.clone(),
        span: span.clone(),
    }];
    let mut shim = Function::new(
        "__incan_future_ctor_race_0".into(),
        Vec::new(),
        future,
        locals,
        Vec::new(),
        span,
    );
    shim.future_callee = Some(callee.clone());
    let retained = retain(BodyIrModule::declarations_only("main".into()), vec![shim], Vec::new())?;
    assert_eq!(
        retained.functions[0].future_callee,
        Some(callee),
        "the native runtime future callee was replaced"
    );
    assert!(
        retained.instances.is_empty(),
        "a native runtime future requested a coroutine instance"
    );
    Ok(())
}

/// Publish one canonical runtime facade with a scalar input and a checked executable payload.
fn governed_frame(module: &mut BodyIrModule, name: &str, is_async: bool) -> (String, Body) {
    let mut body = empty_body(name);
    let identity = CanonicalSymbolId {
        origin: SymbolOrigin::Package {
            library: "incan_native_runtime".into(),
            module_path: vec!["runtime".into()],
        },
        ..CanonicalSymbolId::module_declaration(
            vec!["runtime".into()],
            name,
            SemanticSourceTargetKind::Function,
            body.span,
        )
    };
    body.direct_call_id = CompilerNodeId::declaration("runtime", name);
    body.canonical = Some(identity.clone());
    body.is_async = is_async;
    body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    body.locals.push(LocalDecl {
        id: LocalId(0),
        name: Some("value".into()),
        identity: None,
        ty: body.return_type.clone(),
        inferred_loan: false,
        origin: LocalOrigin::Parameter,
        scope: body.block.scope,
        span: body.span,
    });
    body.params.push(CallableParam {
        local: LocalId(0),
        name: "value".into(),
        ty: body.return_type.clone(),
        kind: IncanCallableParamKind::Normal,
        span: body.span,
        default: CallableParamDefault::Required,
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    });
    body.param_locals.push(LocalId(0));
    std::sync::Arc::make_mut(&mut body.block).stmts.push(Statement {
        kind: StatementKind::Return {
            value: Some(Operand::Constant(Constant::Int(17))),
        },
        span: body.span,
    });
    let path = format!("incan_native_runtime::{name}");
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: path.clone(),
        canonical: identity,
    });
    (path, body)
}

/// A closed synchronous facade and deferred future resolve their ABI while retaining the original executable for
/// demand.
#[test]
fn governed_runtime_signatures_preserve_the_selected_executables() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("main".into());
    let (plain_path, plain) = governed_frame(&mut module, "plain", false);
    let (async_path, deferred) = governed_frame(&mut module, "deferred", true);
    let span = source_span("main.incn", 1, 1);
    let future = PlanType::Future(vec![PlanType::Int]);
    let mut shim = Function::new(
        "boxed".into(),
        vec![incan_mir_plan_native::Parameter {
            name: "value".into(),
            ty: PlanType::Int,
            span: span.clone(),
        }],
        future,
        Vec::new(),
        Vec::new(),
        span.clone(),
    );
    shim.future_callee = Some(Callee {
        kind: CalleeKind::Instantiated(async_path, Vec::new()),
        span: span.clone(),
    });
    let external = ExternalFunction {
        loan_contract: Default::default(),
        path: plain_path,
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int],
        return_type: PlanType::Int,
        span,
    };
    let plain_symbol = crate::classes::function_name(&module, &plain);
    let deferred_symbol = crate::async_::evaluator_name(&module, &deferred);
    module.bodies = vec![plain.clone(), deferred.clone()];
    let retained = retain(module, vec![shim], vec![external])?;
    assert!(retained.externals.is_empty());
    assert_eq!(retained.redirects.bindings.len(), 1);
    assert_eq!(
        retained.redirects.bindings[0].replacement,
        CalleeKind::Planned(plain_symbol)
    );
    assert!(matches!(
        &retained.functions[0].future_callee,
        Some(callee) if callee.kind == CalleeKind::Planned(deferred_symbol)
    ));
    assert_eq!(retained.instances.len(), 2);
    assert_eq!(retained.instances[0].body.block, deferred.block);
    assert_eq!(retained.instances[1].body.block, plain.block);
    Ok(())
}
