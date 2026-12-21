//! Generic instance requests a keyed product carries restore the exact overload they were made for.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{
    NominalKind, NominalReference, decode_instance_request, describe_nominals, encode_instance_request,
};
use incan_semantics_core::body_ir::{
    BodyIrModule, CallableParam, CallableParamDefault, LocalId, Statement, StatementKind,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType,
    IncanType, SemanticSourceTargetKind, SymbolOrigin, generic,
};
use internal_models_native::library_declaration_rows::LibraryDeclarationKey;

use super::bodies::empty_body;
use super::model_types::nominal;
use crate::function_frames::FrameRequests;
use crate::instance_products::{InstanceProducts, InstanceSource, instance_key, request_identity, restore_requests};
use crate::native_type_identity::constructor_index;
use crate::nominal_instances::{close_owner_body_at, retain_frame_nominals};
use crate::nominal_records::{PlanDependencySource, product_nominal_table, sync_product_models, unit_product_nominals};
use crate::program_context::{ProgramContext, retain_nominal_tables, synthetic_program_context};
use crate::symbols::model_symbol;
use crate::type_parameters::{Instance, instantiate, instantiate_declaration, merge_instance_requests};

fn function_identity(name: &str, start: usize, end: usize) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        name,
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(start, end),
    )
}

fn instance(body: incan_semantics_core::body_ir::Body) -> Instance {
    Instance {
        body,
        arguments: Vec::new(),
        owned_callable_slots: Vec::new(),
        original_callable: false,
        callable_defaults: Vec::new(),
    }
}

/// A project's generic model applied to an integer, named by its retained carrier key as checked frames name it.
fn generic_model() -> IncanType {
    let key = format!(
        "{}model_3_617070_3_42696e",
        incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX
    );
    generic(key, vec![IncanType::Primitive(IncanPrimitiveType::Int)])
}

/// A generic model's method closed by the model's collection argument keeps a value parameter owned, as a generic
/// callable's own collection argument does, so the argument it stores moves in. A `mut` parameter keeps borrowing the
/// caller's collection, and a scalar argument changes nothing. A lent `V` stays lent at a collection, a model or an
/// instantiated generic model and is passed by value at a Copy scalar.
#[test]
fn owner_collection_arguments_keep_value_parameters_owned() -> Result<(), String> {
    use IncanInputAccess::{Inferred, InferredShared};
    let mut body = empty_body("set");
    let span = body.span;
    let parameter = |local: u32, name: &str, mutable: bool, input_access| CallableParam {
        local: LocalId(local),
        name: name.into(),
        ty: IncanType::TypeVar("V".into()),
        kind: IncanCallableParamKind::Normal,
        span,
        default: CallableParamDefault::Required,
        mutable,
        native_owned: false,
        native_vector: false,
        input_access,
    };
    body.params = vec![
        parameter(0, "value", false, Inferred),
        parameter(1, "slot", true, Inferred),
        parameter(2, "probe", false, InferredShared),
    ];
    let list = generic("List".into(), vec![IncanType::Primitive(IncanPrimitiveType::Int)]);
    let closed = close_owner_body_at(&body, &["V".into()], std::slice::from_ref(&list))?;
    assert_eq!(closed.params[0].ty, list);
    assert!(closed.params[0].native_owned);
    assert!(!closed.params[1].native_owned);
    assert_eq!(closed.params[2].input_access, InferredShared);
    assert!(!closed.params[2].native_owned);
    let scalar = close_owner_body_at(&body, &["V".into()], &[IncanType::Primitive(IncanPrimitiveType::Int)])?;
    assert!(!scalar.params[0].native_owned);
    assert_eq!(scalar.params[2].input_access, Inferred);
    for model in [IncanType::Named("Held".into()), generic_model()] {
        let closed = close_owner_body_at(&body, &["V".into()], std::slice::from_ref(&model))?;
        assert_eq!(closed.params[2].input_access, InferredShared);
    }
    Ok(())
}

/// An instance lends an inferred loan of a type parameter where it closes at text, a collection, a tuple or a model, an
/// instantiated generic model included, and keeps the value at a Copy scalar, a Rust type or a parameter still open,
/// whether a generic callable or its owner closes it (RFC 164). A local without the fact, a written loan and a loan
/// already settled keep their type.
#[test]
fn inferred_loans_of_a_type_parameter_settle_at_their_argument() -> Result<(), String> {
    use incan_semantics_core::body_ir::{LocalDecl, LocalOrigin, ScopeId};
    let mut body = empty_body("count");
    let span = body.span;
    let shared = |ty: IncanType| IncanType::Ref(Box::new(ty));
    let parameter = IncanType::TypeVar("V".into());
    let held = IncanType::Named("Held".into());
    let local = |id: u32, ty: IncanType, inferred_loan: bool| LocalDecl {
        id: LocalId(id),
        name: Some(format!("local{id}")),
        identity: None,
        ty,
        inferred_loan,
        origin: LocalOrigin::UserBinding,
        scope: ScopeId(0),
        span,
    };
    body.locals = vec![
        local(0, parameter.clone(), true),
        local(1, parameter.clone(), false),
        local(2, shared(parameter.clone()), false),
        local(3, shared(held.clone()), true),
    ];
    let types = |closed: incan_semantics_core::body_ir::Body| -> Vec<IncanType> {
        closed.locals.into_iter().map(|local| local.ty).collect()
    };
    let mut callable = body.clone();
    callable.canonical = Some(function_identity("count", 0, 10));
    callable.type_parameters = vec!["V".into()];
    let int = IncanType::Primitive(IncanPrimitiveType::Int);
    for (argument, lent) in [
        (IncanType::Primitive(IncanPrimitiveType::Str), true),
        (held.clone(), true),
        (int.clone(), false),
        (generic("List".into(), vec![int.clone()]), true),
        (generic("Dict".into(), vec![int.clone(), int.clone()]), true),
        (generic("Set".into(), vec![int.clone()]), true),
        (IncanType::Tuple(vec![int.clone(), int.clone()]), true),
        (generic_model(), true),
        (generic("std::sync::Arc".into(), vec![int]), false),
        (IncanType::Named("std::time::Duration".into()), false),
        (IncanType::TypeVar("W".into()), false),
    ] {
        let item = if lent {
            shared(argument.clone())
        } else {
            argument.clone()
        };
        let expected = vec![item, argument.clone(), shared(argument.clone()), shared(held.clone())];
        let arguments = std::slice::from_ref(&argument);
        assert_eq!(types(close_owner_body_at(&body, &["V".into()], arguments)?), expected);
        assert_eq!(types(instantiate(&callable, arguments, &[])?), expected);
    }
    Ok(())
}

/// Moving requests between frame producers preserves the selected body allocation and first occurrence order.
#[test]
fn merging_instance_requests_transfers_the_checked_template() {
    let mut body = empty_body("compute");
    body.canonical = Some(function_identity("compute", 1, 21));
    std::sync::Arc::make_mut(&mut body.block).stmts.push(Statement {
        kind: StatementKind::Return { value: None },
        span: HirSourceSpan::new(12, 21),
    });
    let mut omitted = empty_body("other");
    omitted.canonical = Some(function_identity("other", 22, 43));
    let first = instance(body.clone());
    let original = first.body.block.stmts.as_ptr();
    let mut instances = Vec::new();
    merge_instance_requests(&mut instances, vec![first, instance(body), instance(omitted)]);
    assert_eq!(instances.len(), 2);
    assert_eq!(instances[0].body.block.stmts.as_ptr(), original);
    assert_eq!(instances[1].body.name, "other");
}

/// A TOML decoder product can name a document slot that only its closed instance adds to the unit.
#[test]
fn governed_instance_products_include_late_nominal_layouts() -> Result<(), String> {
    let mut identity = CanonicalSymbolId::module_declaration(
        vec!["toml".into()],
        "_Decoded",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 10),
    );
    identity.origin = SymbolOrigin::Package {
        library: "std/data".into(),
        module_path: vec!["toml".into()],
    };
    let mut template = nominal(identity, "_Decoded", &[]);
    template.type_parameters.push("T".into());
    template.type_parameter_count = 1;
    template.name = template.template_carrier_name();
    let concrete = IncanType::Generic {
        base: template.name.clone(),
        args: vec![IncanType::Primitive(IncanPrimitiveType::Str)],
    };
    let mut templates = BodyIrModule::declarations_only("pub::std/data::toml".into());
    templates.nominal_declarations.push(template);
    let template_index = constructor_index(&templates.nominal_declarations);
    let mut context = BodyIrModule::declarations_only("app".into());
    let mut program = synthetic_program_context(&context, Arc::default());
    let mut products = product_nominal_table(&mut program, &[], Some("products"));
    let mut decode = empty_body("_decode_at");
    decode.return_type = concrete;
    let added = retain_frame_nominals(&template_index, &context, &templates, &decode, &mut Vec::new())?;
    assert_eq!(added.len(), 1);
    let reference = NominalReference {
        kind: NominalKind::Model,
        index: 0,
        name: model_symbol(&added[0].name),
    };
    context.nominal_declarations.extend(added);
    retain_nominal_tables(&mut program, &context)?;
    sync_product_models(&mut program, &mut products)?;
    let independently_described = unit_product_nominals(&mut program, &[]);
    let references = [reference];
    assert_eq!(
        describe_nominals(&references, &products)?,
        describe_nominals(&references, &independently_described)?,
    );
    Ok(())
}

/// A checked dependency has a selected manifest and no Rust declaration lookups.
#[derive(Debug)]
struct Provider;

impl PlanDependencySource for Provider {
    /// There is no native item in this unit.
    fn definition(&self, _path: &str) -> Option<(String, LibraryDeclarationKey)> {
        None
    }

    /// Only the selected package supplies a checked template generation.
    fn package_generation(&self, library: &str) -> Option<Arc<str>> {
        (library == "provider").then(|| Arc::from("provider@1#current"))
    }
}

/// The consumer need not check a body again when its exact governed provider supplies the instance witness.
#[test]
fn governed_generic_instances_use_the_selected_provider_witness() -> Result<(), String> {
    let mut template = empty_body("pick");
    let mut canonical = function_identity("pick", 0, 10);
    canonical.origin = SymbolOrigin::Package {
        library: "provider".into(),
        module_path: vec!["lib".into()],
    };
    template.canonical = Some(canonical);
    template.type_parameters.push("T".into());
    let request = instance(template);
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies.push(request.body.clone());
    let mut program = synthetic_program_context(&module, Arc::default());
    let products = InstanceProducts {
        directory: "products".into(),
        generation: Some("compiler".into()),
        admitted: BTreeMap::new(),
        report: Some("report".into()),
        overflow_checks: false,
        linked: Arc::default(),
    };
    let source = InstanceSource {
        source: "",
        file: "provider/lib.incn",
    };
    assert!(instance_key(&products, &module, &program, &request, &source)?.is_err());
    Arc::make_mut(&mut program.recorded).select_dependencies(Arc::new(Provider));
    assert!(instance_key(&products, &module, &program, &request, &source)?.is_ok());
    Ok(())
}

/// Reordering overloads preserves signed requests. An old unsigned request requires a unique match.
#[test]
fn generic_instance_requests_select_the_exact_overload() -> Result<(), String> {
    let mut one = empty_body("pick");
    one.canonical = Some(function_identity("pick", 0, 10));
    one.type_parameters = vec!["T".into()];
    std::sync::Arc::make_mut(&mut one.block).stmts.push(Statement {
        kind: StatementKind::Return { value: None },
        span: one.span,
    });
    let concrete = [IncanType::Primitive(IncanPrimitiveType::Int)];
    let executable = instantiate(&one, &concrete, &[])?;
    let declaration = instantiate_declaration(&one, &concrete, &[])?;
    assert!(!executable.block.stmts.is_empty());
    assert!(declaration.block.stmts.is_empty());
    assert_eq!(declaration, executable.declaration_view());
    let mut two = empty_body("pick");
    two.canonical = Some(function_identity("pick", 12, 28));
    two.span = HirSourceSpan::new(12, 28);
    two.direct_call_id = CompilerNodeId::declaration_span("app", 12, 28);
    two.type_parameters = vec!["T".into()];
    two.params = vec![CallableParam {
        local: LocalId(0),
        name: "value".into(),
        ty: one.return_type.clone(),
        kind: IncanCallableParamKind::Normal,
        span: one.span,
        default: CallableParamDefault::Required,
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    }];
    let mut module = BodyIrModule::declarations_only("app".into());
    module.bodies = vec![two.clone(), one.clone()];
    let short = request_identity(&instance(one.clone()))?;
    let long = request_identity(&instance(two.clone()))?;
    assert_ne!(
        short, long,
        "distinct checked signatures produced identical request bytes"
    );
    let Some(found) = restore_requests(&[short.clone(), long.clone()], &module, None) else {
        return Err("signed overload requests did not restore".into());
    };
    assert_eq!(found.len(), 2, "one of two restored overloads disappeared");
    assert!(
        found[0].body.params.is_empty(),
        "first signed request restored the wrong overload"
    );
    assert_eq!(
        found[1].body.params.len(),
        1,
        "second signed request restored the wrong overload"
    );
    let (stable, arguments, slots, original) = decode_instance_request(&short)?;
    let unsigned = stable.split('|').next().unwrap_or_default().to_owned();
    let old = encode_instance_request(&unsigned, &arguments, &slots, original)?;
    assert!(
        restore_requests(&[old.clone()], &module, None).is_none(),
        "an ambiguous legacy request was accepted"
    );
    module.bodies = vec![one];
    assert!(
        restore_requests(&[old], &module, None).is_some(),
        "a uniquely identified historical request was lost"
    );
    module.bodies = vec![two.clone(), two];
    assert!(
        restore_requests(&[long], &module, None).is_none(),
        "two current bodies had the same signed identity"
    );
    verify_frozen_member()
}

/// A product's requests keep the carriers its callbacks return, in order and apart from its instances.
fn verify_callback_carriers(request: Instance, module: &BodyIrModule, program: &ProgramContext) -> Result<(), String> {
    let field = |payload| {
        let stored = generic("Option".into(), vec![IncanType::Primitive(payload)]);
        generic("Result".into(), vec![stored, IncanType::Named("CrumbError".into())])
    };
    let requests = FrameRequests {
        instances: vec![request],
        carriers: vec![field(IncanPrimitiveType::Str), field(IncanPrimitiveType::Int)],
    };
    let encoded = requests.encode(module, program)?;
    assert_eq!(encoded.len(), 3);
    assert_eq!(FrameRequests::restore(&encoded, module, program), Some(requests));
    Ok(())
}

/// A checked dependency retains a method closed over its own parameters or over its receiver's parameters.
fn verify_frozen_member() -> Result<(), String> {
    use std::sync::Arc;

    use incan_semantics_core::body_ir::{LocalDecl, LocalOrigin, ScopeId, TraitTypeArgument};
    use incan_semantics_core::{IncanPrimitiveType, IncanType, SymbolOrigin};

    use crate::body_index::body_index;
    use crate::instance_products::encode_requests;
    use crate::program_context::synthetic_program_context;
    use crate::type_parameters::{enqueue_instances, instance_queue};

    let mut nominal = function_identity("Table", 0, 40);
    nominal.origin = SymbolOrigin::Package {
        library: "provider".into(),
        module_path: vec!["lib".into()],
    };
    let mut member = empty_body("get");
    member.canonical = Some(nominal.generated_member("get", SemanticSourceTargetKind::Method));
    member.type_parameters = vec!["T".into()];
    member.locals.push(LocalDecl {
        id: LocalId(0),
        name: Some("self".into()),
        identity: None,
        ty: incan_semantics_core::IncanType::Named("Table".into()),
        inferred_loan: false,
        origin: LocalOrigin::Receiver { mutable: false },
        scope: ScopeId(0),
        span: member.span,
    });
    let mut module = BodyIrModule::declarations_only("consumer".into());
    module.bodies.push(member.clone());
    let mut program = synthetic_program_context(&module, Arc::default());
    program.body_indices = body_index(&module);
    let request = instance(member);
    let encoded = encode_requests(std::slice::from_ref(&request), &module, &program)?;
    assert_eq!(
        restore_requests(&encoded, &module, Some(&program)),
        Some(vec![request.clone()])
    );
    verify_callback_carriers(request, &module, &program)?;
    module.bodies.push(module.bodies[0].clone());
    program.body_indices = body_index(&module);
    assert!(restore_requests(&encoded, &module, Some(&program)).is_none());

    let mut member = module.bodies[0].clone();
    member.type_parameters.clear();
    member.nominal_instantiation.push(TraitTypeArgument {
        parameter: "T".into(),
        argument: IncanType::Primitive(IncanPrimitiveType::Int),
    });
    let mut another = member.clone();
    another.nominal_instantiation[0].argument = IncanType::Primitive(IncanPrimitiveType::Str);
    module.bodies = vec![another.clone(), member.clone()];
    program.body_indices = body_index(&module);
    let requests = vec![instance(member), instance(another)];
    let encoded = encode_requests(&requests, &module, &program)?;
    assert_ne!(encoded[0], encoded[1]);
    let restored =
        restore_requests(&encoded, &module, Some(&program)).ok_or("closed receiver requests did not restore")?;
    assert_eq!(restored, requests);
    let mut queue = instance_queue();
    let mut restored = restored;
    enqueue_instances(&mut queue, &mut restored);
    assert!(queue.pending.into_iter().eq(requests));
    Ok(())
}
