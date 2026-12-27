//! A decorated binding adds only its checked decorator application to the namespace and planning records.

use super::namespace_directory::NamespaceItems;
use super::{
    Body, BodyIrModule, EncodedExecutableNamespace, ExecutableScopeRecords, GraphExecutableBodyRows, SharedIdentities,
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
    pub(super) namespace: EncodedExecutableNamespace,
    pub(super) items: NamespaceItems,
    roster: super::EncodedPlanRoster,
    scopes: ExecutableScopeRecords,
}

impl Records {
    /// Pack the module's scopes and encode both records the way the producer publishes them.
    pub(super) fn of(module: &mut BodyIrModule) -> Result<Self, String> {
        let scopes = ExecutableScopeRecords::pack(SOURCE, module, None)?;
        let namespace = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots, None)?;
        let roster = encode_namespace_plan_roster(SOURCE, module, &scopes, &[], None)?;
        Ok(Self {
            items: NamespaceItems::new(&namespace),
            namespace,
            roster,
            scopes,
        })
    }

    /// The stored bytes of the roster: its directory and every item.
    fn roster_size(&self) -> usize {
        self.roster.directory.len() + self.roster.items.iter().map(Vec::len).sum::<usize>()
    }

    /// The stored bytes of the namespace: its directory and every item.
    pub(super) fn namespace_size(&self) -> usize {
        self.namespace.directory.len() + self.items.bytes()
    }

    /// Restore the whole namespace from its directory, its items and its scopes.
    pub(super) fn restore(&self) -> Result<BodyIrModule, String> {
        let namespace = internal_models::decode_executable_namespace_frame(&self.namespace.directory)?;
        Ok(restore_graph_executable_namespace(
            namespace,
            SOURCE,
            |addresses| self.items.all(addresses).map_err(String::from),
            |digest| self.scope(digest),
        )?)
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
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: SOURCE.into(),
        interface: vec![1],
        body_ir: records.namespace.directory.clone(),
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
        let restored = rows.body(position, body, |demand| {
            records.items.supply(demand, |digest| records.scope(digest))
        })?;
        assert_eq!(restored, *body);
    }
    // A position past the directory's bodies is refused before anything is asked of the snapshot.
    let past = module.bodies.len();
    let refused = rows.body(past, &module.bodies[0], |_| {
        Err("a body past the directory asked the snapshot".into())
    });
    assert_eq!(
        refused.err().as_deref(),
        Some("executable namespace omits a selected declaration")
    );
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
        let restored = rows.static_initializer(position, body, scope, |demand| {
            records.items.supply(demand, |digest| records.scope(digest))
        })?;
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
            std::sync::Arc::new(|_: &[super::ExecutableItemAddress]| Err("no items".into())),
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
    let namespace = records.namespace_size().saturating_sub(plain_records.namespace_size());
    let roster = records.roster_size().saturating_sub(plain_records.roster_size());
    assert!(
        namespace <= namespace_applications + BINDINGS * ROW_BYTES,
        "the namespace grows {namespace} B for {namespace_applications} B of applications"
    );
    assert!(
        roster <= roster_applications + BINDINGS * ROW_BYTES,
        "the roster grows {roster} B for {roster_applications} B of applications"
    );

    let restored = records.restore()?;
    decorated.published_callables.clear();
    assert_eq!(restored, decorated);
    verify_indexed_rows(&decorated, &records)?;
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let items = records.roster.supplier();
    let native = open_namespace_plan_roster(
        &records.roster.directory,
        SOURCE,
        items.clone(),
        plan_only,
        |_, reason, owner| {
            Err(NamespacePlanningError::Projection(format!(
                "native preparation opened full nominal bindings of {owner}: {reason}"
            )))
        },
    )?;
    assert_eq!(native.decorated_bindings.len(), BINDINGS);
    assert_eq!(native.static_declarations.len(), decorated.static_declarations.len());
    verify_positioned_planning(SOURCE, &records.roster.directory, items, &native)?;
    Ok(())
}

/// A module whose decorated bindings fill more than one page of rows stores them as pages, so its directories stay
/// small, and it restores and reads by position the same as a module that keeps its rows whole.
#[test]
fn decorated_bindings_past_one_page_are_paged() -> Result<(), Box<dyn std::error::Error>> {
    use super::super::super::CheckedNamespaceInterface;
    use super::super::{Cell, read_fields, to_cell};
    use super::field;

    const COPIES: usize = 8_000;
    assert_eq!(CheckedNamespaceInterface::SCHEMA, 26);
    let mut module = checked_module(&functions(1, true))?;
    let binding = module.decorated_bindings[0].clone();
    let identity = binding.original_body.canonical.clone();
    let frame = module
        .bodies
        .iter()
        .position(|body| body.canonical == identity)
        .ok_or("the decorated frame is missing")?;
    let storage = module
        .static_declarations
        .iter()
        .position(|declaration| matches!(&declaration.initial, StaticInitializer::Computed(body) if body.canonical == identity))
        .ok_or("the decorated storage is missing")?;
    let (wrapper, stored) = (
        module.bodies[frame].clone(),
        module.static_declarations[storage].clone(),
    );
    for _ in 1..COPIES {
        module.bodies.push(wrapper.clone());
        module.static_declarations.push(stored.clone());
        module.decorated_bindings.push(binding.clone());
    }
    let records = Records::of(&mut module)?;
    // Both directories hold the top page of each binding list, which names the pages below it, never the rows.
    for (directory, roster) in [(&records.namespace.directory, false), (&records.roster.directory, true)] {
        let atom = if roster {
            let reader = internal_models::prepare_namespace_plan_roster_reader()?;
            internal_models_native::namespace_rows::decode_prepared_checked_projection(&reader, directory)?
        } else {
            internal_models::decode_executable_namespace_frame(directory)?
        };
        let Cell::Record(fields) = to_cell(atom)? else {
            return Err("expected a directory".into());
        };
        let Some((_, Cell::Tuple(lists))) = fields.into_iter().find(|(identity, _)| *identity == field(b"bindng"))
        else {
            return Err("expected decorated binding lists".into());
        };
        for list in lists {
            let Cell::Record(page) = list else {
                return Err("expected a list page".into());
            };
            let [Cell::List(entries), Cell::List(pages)] = read_fields(page, [field(b"entrs_"), field(b"pages_")])?
            else {
                return Err("expected a list page".into());
            };
            assert!(
                entries.is_empty() && pages.len() > 1,
                "a binding list of {COPIES} entries is one page"
            );
        }
    }
    let restored = records.restore()?;
    module.published_callables.clear();
    assert_eq!(restored, module);
    verify_indexed_rows(&module, &records)?;
    let items = records.roster.supplier();
    let native = open_namespace_plan_roster(
        &records.roster.directory,
        SOURCE,
        items.clone(),
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, reason, owner| {
            Err(NamespacePlanningError::Projection(format!(
                "native preparation opened full nominal bindings of {owner}: {reason}"
            )))
        },
    )?;
    assert_eq!(native.decorated_bindings.len(), COPIES);
    // A receiver demand opens the first copy's frame as its wrapper, through one page of the frame lookup and one of
    // the rows; finishing the placement reads every row.
    let record =
        internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: records.roster.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?;
    let view = internal_models_native::checker_records::decode_owned_namespace_view(&record)
        .map_err(|error| format!("{error:?}"))?;
    let roster = super::NamespacePlanRoster::open(view.body_ir, SOURCE, items)?;
    let mut positioned = roster.positioned()?.ok_or("missing positioned declarations")?;
    let target = identity.as_ref().ok_or("the decorated original has no identity")?;
    let opened = positioned
        .read(crate::checker_records::NamespaceReceiverDemand::Method(target))?
        .ok_or("missing positioned declaration")?;
    let crate::checker_records::NamespaceReceiverRow::Body(body) = opened.as_ref() else {
        return Err("the demand opened a row outside the bodies".into());
    };
    assert_eq!(body, &native.bodies[frame]);
    drop(opened);
    let prepared = roster.finish_positioned(
        positioned,
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, _, _| Err(NamespacePlanningError::MissingScope),
    )?;
    assert_eq!(prepared, native);
    Ok(())
}
