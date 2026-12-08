//! Generic instance requests a keyed product carries restore the exact overload they were made for.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::{decode_instance_request, encode_instance_request};
use incan_semantics_core::body_ir::{BodyIrModule, CallableParam, CallableParamDefault, LocalId};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess,
    SemanticSourceTargetKind, SymbolOrigin,
};
use internal_models_native::library_declaration_rows::LibraryDeclarationKey;

use super::bodies::empty_body;
use crate::instance_products::{InstanceProducts, InstanceSource, instance_key, request_identity, restore_requests};
use crate::nominal_records::PlanDependencySource;
use crate::program_context::synthetic_program_context;
use crate::type_parameters::Instance;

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
    }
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
        linked: BTreeSet::new(),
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
    assert_eq!(restore_requests(&encoded, &module, Some(&program)), Some(vec![request]));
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
