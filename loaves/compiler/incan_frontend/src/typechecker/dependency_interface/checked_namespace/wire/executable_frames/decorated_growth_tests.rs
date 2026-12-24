//! A decorated binding adds only its checked decorator application to the namespace and planning records.

use super::{
    Body, BodyIrModule, ExecutableScopeRecords, GraphExecutableBodyRows, SharedIdentities,
    encode_graph_executable_namespace, encode_namespace_plan_roster, open_graph_executable_scope,
    open_namespace_plan_roster, planning_roster, restore_graph_executable_namespace, static_initializer_scope_range,
    to_atom, verify_positioned_planning,
};
use crate::body_ir::{BodyIrContext, ProviderOperationCatalog};
use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError};
use crate::typechecker::TypeChecker;
use incan_semantics_core::body_ir::StaticInitializer;

/// The decorator, in its own module as a program imports it.
const DECORATE: &str = "pub def keep[F](func: F) -> F:\n    return func\n";

/// Bindings in each measured module.
const BINDINGS: usize = 16;

/// What one binding's row adds besides its application's contents: its frame and storage positions, the field
/// identities of the row and of the application, and the scope slots of the original and the initializer.
const ROW_BYTES: usize = 128;

const SOURCE: &str = "src/decorated.incn";

/// `count` functions, decorated or not, each called once from one entry body.
fn functions(count: usize, decorated: bool) -> String {
    let mut source = String::from("from decorate import keep\n\n");
    for index in 0..count {
        if decorated {
            source.push_str("@keep\n");
        }
        source.push_str(&format!("def g{index}(value: int) -> int:\n    return value\n\n"));
    }
    source.push_str("pub def entry() -> int:\n    mut total = 0\n");
    for index in 0..count {
        source.push_str(&format!("    total += g{index}({index})\n"));
    }
    source.push_str("    return total\n");
    source
}

/// Check one library module and build its Body IR.
pub(super) fn checked_module(source: &str) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    let parse = |source: &str| -> Result<_, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    };
    let program = parse(source)?;
    let decorate = parse(DECORATE)?;
    let path = vec!["decorated".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path.clone()));
    let directory = tempfile::tempdir()?;
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    checker
        .check_test_program_with_imports(&program, &[("decorate", &decorate)])
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    Ok(crate::body_ir::build_body_ir_module(&program, &path, &facts, &context))
}

/// The encoded namespace record and planning roster of one module, with its scope records.
pub(super) struct Records {
    pub(super) namespace: Vec<u8>,
    roster: Vec<u8>,
    scopes: ExecutableScopeRecords,
}

impl Records {
    /// Pack the module's scopes and encode both records the way the producer publishes them.
    pub(super) fn of(module: &mut BodyIrModule) -> Result<Self, String> {
        let scopes = ExecutableScopeRecords::pack(SOURCE, module)?;
        let namespace = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots)?;
        let roster = encode_namespace_plan_roster(SOURCE, module, &scopes, &[])?;
        Ok(Self {
            namespace,
            roster,
            scopes,
        })
    }

    /// Resolve a scope digest from this module's own scope records.
    pub(super) fn scope(&self, digest: &str) -> Result<SharedIdentities, String> {
        let bytes = self.scopes.values.get(digest).ok_or("missing decorated test scope")?;
        Ok(open_graph_executable_scope(bytes, SOURCE, digest)?)
    }
}

/// The encoded size of one body as the namespace record stores it, without its nominal scope.
fn body_size(body: &Body) -> Result<usize, String> {
    let mut body = body.clone();
    body.named_type_identities = SharedIdentities::default();
    Ok(internal_models::encode_executable_body(&to_atom(super::super::executable_body_value(&body)))?.len())
}

/// The bytes a binding's replacement initializer holds beyond its original's declaration: the decorator application.
///
/// The planning roster stores both without their execution, so its application has no statements or lexical scopes.
fn application_size(original: &Body, initializer: &Body, roster: bool) -> Result<usize, String> {
    if roster {
        let (mut original, mut initializer) = (original.clone(), initializer.clone());
        planning_roster::take_body_execution(&mut original);
        planning_roster::take_body_execution(&mut initializer);
        return application_size(&original, &initializer, false);
    }
    let mut bare = initializer.clone();
    bare.return_type = original.return_type.clone();
    bare.locals.clear();
    bare.scopes.clear();
    bare.take_statement_block();
    bare.callable_representation = None;
    Ok(body_size(initializer)? - body_size(&bare)?)
}

/// Each binding's replacement initializer, from its module storage or its own field.
fn initializers(module: &BodyIrModule) -> Vec<&Body> {
    module
        .decorated_bindings
        .iter()
        .filter_map(|binding| {
            binding.initializer.as_deref().or_else(|| {
                module
                    .static_declarations
                    .iter()
                    .find_map(|declaration| match &declaration.initial {
                        StaticInitializer::Computed(body) if body.canonical == binding.original_body.canonical => {
                            Some(body.as_ref())
                        }
                        _ => None,
                    })
            })
        })
        .collect()
}

/// Read every frame and static initializer of the namespace record by position, as a lowering consumer does.
fn verify_indexed_rows(module: &BodyIrModule, records: &Records) -> Result<(), String> {
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        module: SOURCE.into(),
        interface: vec![1],
        body_ir: records.namespace.clone(),
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    })
    .map_err(|error| format!("{error:?}"))?;
    let view = decode_owned_namespace_view(&record).map_err(|error| format!("{error:?}"))?;
    let rows = GraphExecutableBodyRows::open(
        &internal_models::prepare_executable_namespace_reader()?,
        &view.body_ir,
        SOURCE,
        &module.module_id,
        module.bodies.len(),
        records.scopes.slots.len(),
    )?;
    for (position, body) in module.bodies.iter().enumerate() {
        assert_eq!(rows.body(position, body, |digest| records.scope(digest))?, *body);
    }
    let scope_positions = static_initializer_scope_range(module, records.scopes.slots.len())?;
    let computed =
        module
            .static_declarations
            .iter()
            .enumerate()
            .filter_map(|(position, declaration)| match &declaration.initial {
                StaticInitializer::Computed(body) => Some((position, body.as_ref())),
                _ => None,
            });
    for ((position, body), scope) in computed.zip(scope_positions) {
        let restored = rows.static_initializer(position, body, scope, |digest| records.scope(digest))?;
        assert_eq!(restored, *body);
    }
    Ok(())
}

/// Decorated functions grow both records by their applications and a fixed row each, and the records reopen whole.
#[test]
fn decorated_bindings_grow_records_by_their_application_only() -> Result<(), Box<dyn std::error::Error>> {
    for version in 1_u32..=6 {
        let legacy = postcard::to_stdvec(&(version, 0_usize))?;
        let result = open_namespace_plan_roster(
            &legacy,
            SOURCE,
            NamespaceDeclarationUse::NativePreparation(&Default::default()),
            |_, _, _| Err(NamespacePlanningError::MissingScope),
        );
        assert!(
            matches!(result, Err(NamespacePlanningError::Version(_))),
            "version {version}: {result:?}"
        );
    }
    let mut plain = checked_module(&functions(BINDINGS, false))?;
    let mut decorated = checked_module(&functions(BINDINGS, true))?;
    assert!(plain.decorated_bindings.is_empty());
    assert_eq!(decorated.decorated_bindings.len(), BINDINGS);
    let initializers = initializers(&decorated);
    assert_eq!(initializers.len(), BINDINGS);
    let applications = |roster| -> Result<usize, String> {
        let bindings = decorated.decorated_bindings.iter().zip(&initializers);
        bindings
            .map(|(binding, initializer)| application_size(&binding.original_body, initializer, roster))
            .sum()
    };
    let (namespace_applications, roster_applications) = (applications(false)?, applications(true)?);
    let plain_records = Records::of(&mut plain)?;
    let records = Records::of(&mut decorated)?;
    let growth = |decorated: &[u8], plain: &[u8]| decorated.len().saturating_sub(plain.len());
    let namespace = growth(&records.namespace, &plain_records.namespace);
    let roster = growth(&records.roster, &plain_records.roster);
    assert!(
        namespace <= namespace_applications + BINDINGS * ROW_BYTES,
        "the namespace grows {namespace} B for {namespace_applications} B of applications"
    );
    assert!(
        roster <= roster_applications + BINDINGS * ROW_BYTES,
        "the roster grows {roster} B for {roster_applications} B of applications"
    );

    let namespace = internal_models::decode_executable_namespace_frame(&records.namespace)?;
    let restored = restore_graph_executable_namespace(namespace, SOURCE, |digest| records.scope(digest))?;
    decorated.published_callables.clear();
    assert_eq!(restored, decorated);
    verify_indexed_rows(&decorated, &records)?;
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let native = open_namespace_plan_roster(&records.roster, SOURCE, plan_only, |_, reason, owner| {
        Err(NamespacePlanningError::Projection(format!(
            "native preparation opened full nominal bindings of {owner}: {reason}"
        )))
    })?;
    assert_eq!(native.decorated_bindings.len(), BINDINGS);
    assert_eq!(native.static_declarations.len(), decorated.static_declarations.len());
    verify_positioned_planning(SOURCE, &records.roster, &native)?;
    Ok(())
}
