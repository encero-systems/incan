//! Demand checked initializer and decorator roles independently.

use std::borrow::Cow;
use std::sync::Arc;

use super::{admit_fixture, check_fixture, eager_fixture_plan, issue_fixture, prepare_frames};
use crate::adapter::active_plan::NativeBodySource;
use incan_frontend::checker_records::NamespaceDeclarationUse;
use incan_frontend::typechecker::executable_frames::ExecutableScopeRecords;
use incan_lowering::{
    BodyCustody, BodyExecution, NamespaceBodyDemand, NamespaceExecutableSource, RecordedLayouts,
    namespace_nominal_frames,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation};
use incan_semantics_core::executable_representation::CheckedBodyRole;

pub(super) const STATIC_OPERATIONS: &str = concat!(
    "def first() -> set[int]:\n    return {1}\n\n",
    "def next_value() -> dict[str, int]:\n    return {\"old\": len(MEMBERS)}\n\n",
    "static MEMBERS: set[int] = first()\n",
    "static COUNTS: dict[str, int] = next_value()\n",
    "static ITEMS: list[int] = [1]\n",
    "static FLAG: bool = true\n",
    "static RATIO: float = 1.5\n",
    "static COUNT: int = 17\n",
    "static LABEL: str = \"old\"\n",
    "const RAW: FrozenDict[str, bytes] = {\"one\": b\"one\"}\n\n",
    "def own_baked_bytes(values: FrozenDict[str, bytes]) -> bytes:\n    return values[\"one\"]\n\n",
    "def update() -> None:\n",
    "    MEMBERS = {2, 3}\n",
    "    COUNTS = {\"new\": 2, \"other\": 3}\n",
    "    ITEMS = [2, 3]\n",
    "    FLAG = false\n",
    "    RATIO = 2.5\n",
    "    COUNT = 18\n",
    "    LABEL = \"new\"\n\n",
    "def main() -> int:\n",
    "    assert FLAG\n",
    "    assert RATIO == 1.5\n",
    "    assert COUNT == 17\n",
    "    assert LABEL == \"old\"\n",
    "    assert len(MEMBERS) == 1\n",
    "    assert len(COUNTS) == 1\n",
    "    assert len(ITEMS) == 1\n",
    "    assert COUNTS[\"old\"] == 1\n",
    "    assert own_baked_bytes(RAW) == b\"one\"\n",
    "    update()\n",
    "    assert not FLAG\n",
    "    assert RATIO == 2.5\n",
    "    assert COUNT == 18\n",
    "    assert LABEL == \"new\"\n",
    "    assert len(MEMBERS) == 2\n",
    "    assert len(COUNTS) == 2\n",
    "    assert len(ITEMS) == 2\n",
    "    return 0\n",
);

/// A fixture namespace's items by the digest its directory names them by.
type FixtureItems = std::collections::BTreeMap<String, incan_frontend::typechecker::executable_frames::ItemBytes>;

/// Publish a fixture's checked namespace directory, with its items and scopes.
fn graph_fixture_body_view(
    file: &str,
    module: &mut BodyIrModule,
) -> Result<(internal_models::MappedView, ExecutableScopeRecords, FixtureItems), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::encode_graph_executable_namespace;
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};
    use sha2::{Digest, Sha256};

    let scopes = ExecutableScopeRecords::pack(file, module, None)?;
    let encoded = encode_graph_executable_namespace(file, module, &scopes.digests, &scopes.slots, None)?;
    let items = encoded
        .items
        .into_iter()
        .map(|item| (hex::encode(Sha256::digest(&item)), item.into()))
        .collect();
    let graph = internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: file.into(),
        interface: vec![1],
        body_ir: encoded.directory,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    };
    let encoded = encode_graph_namespace_value(&graph).map_err(|why| format!("{why:?}"))?;
    let backing = decode_owned_namespace_view(&encoded).map_err(|why| format!("{why:?}"))?;
    Ok((backing.body_ir, scopes, items))
}

/// The roster's items by digest, as the request's snapshot supplies them.
fn roster_items(
    encoded: &incan_frontend::typechecker::executable_frames::EncodedPlanRoster,
) -> incan_frontend::typechecker::executable_frames::RosterItems {
    use sha2::{Digest, Sha256};
    let items: std::collections::HashMap<String, std::sync::Arc<[u8]>> = encoded
        .items
        .iter()
        .map(|bytes| {
            (
                hex::encode(Sha256::digest(bytes)),
                std::sync::Arc::from(bytes.as_slice()),
            )
        })
        .collect();
    std::sync::Arc::new(
        move |addresses: &[incan_frontend::typechecker::executable_frames::ExecutableItemAddress]| {
            addresses
                .iter()
                .map(|address| {
                    items
                        .get(&address.digest)
                        .cloned()
                        .ok_or_else(|| format!("missing roster item {}", address.digest))
                })
                .collect()
        },
    )
}

/// Supply one selected read's items from the fixture and its scope from `scope`.
fn supply(
    items: &FixtureItems,
    demand: incan_frontend::typechecker::executable_frames::ExecutableItemDemand<'_>,
    scope: impl FnOnce(&str) -> Result<incan_semantics_core::body_ir::SharedIdentities, String>,
) -> Result<incan_frontend::typechecker::executable_frames::ExecutableItemSupply, String> {
    let selected = demand
        .items
        .iter()
        .map(|address| items.get(&address.digest).cloned().ok_or("missing fixture item"))
        .collect::<Result<_, _>>()?;
    Ok(incan_frontend::typechecker::executable_frames::ExecutableItemSupply {
        items: selected,
        scope: demand.scope.map(scope).transpose()?,
    })
}

/// The selected planning roster leaves computed statics in the indexed executable value.
#[test]
fn checked_graph_reads_only_the_selected_static_initializer() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        GraphExecutableBodyRows, NamespacePlanRoster, encode_namespace_plan_roster, open_graph_executable_scope,
        open_namespace_plan_roster, static_initializer_scope_range,
    };
    use incan_semantics_core::body_ir::{IdentityScope, StaticInitializer};
    use std::collections::BTreeMap;

    let source = "class Counter:\n    pub value: int\n\nstatic FIRST: Counter = Counter(value=2)\n\nstatic SECOND: Counter = Counter(value=3)\n\ndef total() -> int:\n    return FIRST.value + SECOND.value\n";
    let file = "lease.incn";
    let mut module = check_fixture(source)?;
    let StaticInitializer::Computed(second) = &mut module.static_declarations[1].initial else {
        return Err("missing second static initializer".into());
    };
    let counter = second
        .named_type_identities
        .get("Counter")
        .ok_or("missing checked Counter binding")?;
    let distinct = BTreeMap::from([("SecondInitializerCounter".to_owned(), counter.clone())]);
    second.named_type_identities = IdentityScope::with_native(&second.named_type_identities, Arc::new(distinct));
    let (body_view, scopes, items) = graph_fixture_body_view(file, &mut module)?;
    let facts = namespace_nominal_frames(&module);
    let encoded = encode_namespace_plan_roster(file, &mut module, &scopes, &facts, None)?;
    let roster_supply = roster_items(&encoded);
    let planning = encoded.directory;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), facts, "test".into())?;
    let bodies = admit_fixture(&mut layouts, &mut module.clone(), source, BodyCustody::Lowering)?;
    let declarations = open_namespace_plan_roster(
        &planning,
        file,
        roster_supply.clone(),
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, _, _| Err(incan_frontend::checker_records::NamespacePlanningError::MissingScope),
    )?;
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let rows = GraphExecutableBodyRows::open(
        &reader,
        &body_view,
        file,
        &module.module_id,
        module.bodies.len(),
        scopes.slots.len(),
    )?;
    assert_eq!(declarations.static_declarations.len(), 2);
    let static_scopes = static_initializer_scope_range(&declarations, scopes.slots.len())?;
    let transport = internal_models::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: file.into(),
        interface: vec![1],
        body_ir: planning,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    })
    .map_err(|why| format!("{why:?}"))?;
    let companion = internal_models::decode_owned_namespace_view(&transport).map_err(|why| format!("{why:?}"))?;
    let roster = NamespacePlanRoster::open(companion.body_ir, file, roster_supply)?;
    let transported: std::collections::BTreeSet<_> = roster.scope_digests()?.collect();
    let [first_scope, second_scope] = &scopes.slots[static_scopes.clone()] else {
        return Err("missing the two graph static positions".into());
    };
    assert_ne!(first_scope, second_scope);
    for position in [1, 0] {
        let StaticInitializer::Computed(declaration) = &declarations.static_declarations[position].initial else {
            return Err("missing computed initializer declaration".into());
        };
        let StaticInitializer::Computed(executable) = &module.static_declarations[position].initial else {
            return Err("missing computed initializer body".into());
        };
        assert!(declaration.block.stmts.is_empty() && declaration.scopes.is_empty());
        assert!(!executable.block.stmts.is_empty());
        let mut demands = 0;
        let restored = rows.static_initializer(position, declaration, static_scopes.start + position, |demand| {
            supply(&items, demand, |digest| {
                demands += 1;
                assert!(transported.iter().any(|selected| selected.as_str() == digest));
                let bytes = scopes
                    .values
                    .get(digest)
                    .ok_or("static scope digest is outside the graph")?;
                open_graph_executable_scope(bytes, file, digest).map_err(String::from)
            })
        })?;
        assert_eq!(demands, 1);
        assert_eq!(restored, **executable);
        assert_eq!(
            incan_lowering::NamespaceExecutableSource::demand(
                &*bodies,
                declaration,
                NamespaceBodyDemand::StaticInitializer
            )?,
            **executable
        );
        let wrong = rows.static_initializer(1 - position, declaration, static_scopes.start + position, |demand| {
            supply(&items, demand, |digest| {
                let bytes = scopes
                    .values
                    .get(digest)
                    .ok_or("static scope digest is outside the graph")?;
                open_graph_executable_scope(bytes, file, digest).map_err(String::from)
            })
        });
        assert!(matches!(wrong, Err(reason) if reason.contains("omits its selected frame")));
    }
    Ok(())
}

/// The two checked consumers can separately restore the original and the generic decorator computation.
#[test]
fn checked_graph_and_resident_bodies_restore_independent_decorator_roles() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        GraphExecutableBodyRows, encode_namespace_plan_roster, open_namespace_plan_roster,
    };

    let source =
        "def decorate[F](func: F) -> F:\n    return func\n\n@decorate\ndef echo[T](value: T) -> T:\n    return value\n";
    let file = "lease.incn";
    let mut module = check_fixture(source)?;
    let (body_view, scopes, items) = graph_fixture_body_view(file, &mut module)?;
    let facts = namespace_nominal_frames(&module);
    let encoded = encode_namespace_plan_roster(file, &mut module, &scopes, &facts, None)?;
    let roster_supply = roster_items(&encoded);
    let planning = encoded.directory;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), facts, "test".into())?;
    let bodies = admit_fixture(&mut layouts, &mut module.clone(), source, BodyCustody::Lowering)?;
    let declarations = open_namespace_plan_roster(
        &planning,
        file,
        roster_supply.clone(),
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, _, _| Err(incan_frontend::checker_records::NamespacePlanningError::MissingScope),
    )?;
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let rows = GraphExecutableBodyRows::open(
        &reader,
        &body_view,
        file,
        &module.module_id,
        module.bodies.len(),
        scopes.slots.len(),
    )?;
    let [retained] = module.decorated_bindings.as_slice() else {
        return Err("missing checked decorator fixture".into());
    };
    let [declared] = declarations.decorated_bindings.as_slice() else {
        return Err("missing checked decorator declarations".into());
    };
    let original = &declared.original_body;
    let initializer = declared
        .initializer
        .as_deref()
        .ok_or("missing checked decorator initializer")?;
    let expected_initializer = retained
        .initializer
        .as_deref()
        .ok_or("missing executable decorator initializer")?;
    assert!(initializer.block.stmts.is_empty() && original.block.stmts.is_empty());
    let unscoped = |demand: incan_frontend::typechecker::executable_frames::ExecutableItemDemand<'_>| {
        supply(&items, demand, |_| Err("an embedded frame read a scope".into()))
    };
    assert_eq!(
        rows.decorator_initializer(0, initializer, unscoped)?,
        *expected_initializer
    );
    assert_eq!(rows.decorator_original(0, original, unscoped)?, retained.original_body);
    assert_eq!(
        bodies.demand(initializer, NamespaceBodyDemand::DecoratorInitializer)?,
        *expected_initializer
    );
    assert_eq!(
        bodies.demand(original, NamespaceBodyDemand::DecoratorOriginal)?,
        retained.original_body
    );
    assert_eq!(
        bodies.demand(initializer, NamespaceBodyDemand::DecoratorInitializer)?,
        *expected_initializer
    );
    Ok(())
}

/// A fixture namespace's executable rows, joined to its planning roster as the driver joins a selected namespace.
struct FixtureExecutables {
    rows: incan_frontend::typechecker::executable_frames::GraphExecutableBodyRows,
    items: FixtureItems,
    scopes: ExecutableScopeRecords,
    file: &'static str,
}

impl std::fmt::Debug for FixtureExecutables {
    /// Name the fixture; its rows and scopes have no text form.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FixtureExecutables")
    }
}

impl NamespaceExecutableSource for FixtureExecutables {
    /// The fixture's one callable is the only role it publishes.
    fn includes(&self, _: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        Ok(role == CheckedBodyRole::Callable)
    }

    /// Open the callable's row and rejoin it to `frame`, with the defaults the roster left out.
    fn demand(&self, frame: &Body, _: NamespaceBodyDemand) -> Result<Body, String> {
        use incan_frontend::typechecker::executable_frames::{has_deferred_declaration, open_graph_executable_scope};

        let row = self.rows.body(0, frame, |demand| {
            supply(&self.items, demand, |digest| {
                let bytes = self.scopes.values.get(digest).ok_or("missing fixture scope")?;
                open_graph_executable_scope(bytes, self.file, digest).map_err(String::from)
            })
        })?;
        Ok(BodyExecution::from(row).rejoin(frame, has_deferred_declaration(frame)))
    }

    /// Publication reads a default with its callable, never by itself.
    fn source_default<'a>(&'a self, _: &'a Body, _: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        Err("publication read a default apart from its callable".into())
    }
}

/// An edited library publishes its unchanged modules from their planning rosters, which hold no statements of a
/// default. Publication takes them back with the body, and they stay when the body leaves for lowering: a caller in
/// another package that omits the argument evaluates them, and without them reads a value nothing computed (E0381).
#[test]
fn a_republished_library_keeps_the_statements_of_its_defaults() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        GraphExecutableBodyRows, encode_namespace_plan_roster, open_namespace_plan_roster,
    };

    let file = "lease.incn";
    let mut module = check_fixture("def steady(value: int, by: int = 1 + 1) -> int:\n    return value + by\n")?;
    let (body_view, scopes, items) = graph_fixture_body_view(file, &mut module)?;
    let facts = namespace_nominal_frames(&module);
    let encoded = encode_namespace_plan_roster(file, &mut module, &scopes, &facts, None)?;
    let mut roster = open_namespace_plan_roster(
        &encoded.directory,
        file,
        roster_items(&encoded),
        NamespaceDeclarationUse::NativePreparation(&Default::default()),
        |_, _, _| Err(incan_frontend::checker_records::NamespacePlanningError::MissingScope),
    )?;
    let statements = |module: &BodyIrModule| match &module.bodies[0].params[1].default {
        CallableParamDefault::Source(default) => Ok(default.stmts.clone()),
        _ => Err("the fixture has no source default"),
    };
    let authored = statements(&module)?;
    assert!(!authored.is_empty());
    assert!(statements(&roster)?.is_empty() && roster.bodies[0].block.stmts.is_empty());

    let reader = internal_models::prepare_executable_namespace_reader()?;
    let owners = scopes.slots.len();
    let rows = GraphExecutableBodyRows::open(&reader, &body_view, file, &module.module_id, 1, owners)?;
    let mut layouts = RecordedLayouts::default();
    layouts.record_plan_frames("lease", Vec::new(), facts, "test".into())?;
    let source = FixtureExecutables {
        rows,
        items,
        scopes,
        file,
    };
    layouts.select_executable("lease".into(), Arc::new(source))?;

    layouts.prepare_publication_bodies(std::slice::from_mut(&mut roster))?;
    assert_eq!(statements(&roster)?, authored);
    assert_eq!(roster.bodies[0].block, module.bodies[0].block);
    layouts.detach_publication_bodies(std::slice::from_mut(&mut roster))?;
    assert_eq!(statements(&roster)?, authored);
    assert!(roster.bodies[0].block.stmts.is_empty());
    Ok(())
}

/// Claim a decorated overload's initializer and original without claiming either visible wrapper.
#[test]
fn module_decorator_declares_distinct_checked_frames_before_demand() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def pass_int(func: Callable[(int) -> int]) -> Callable[(int) -> int]:\n    return func\n\n",
        "def pass_bool(func: Callable[(bool) -> bool]) -> Callable[(bool) -> bool]:\n    return func\n\n",
        "@pass_int\ndef echo(value: int) -> int:\n    return value\n\n",
        "@pass_bool\ndef echo(value: bool) -> bool:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan(directory, source, "library", &[])?;
    assert_eq!(tables.statics, eager.statics);
    let selected = headers
        .iter()
        .enumerate()
        .filter(|(_, header)| {
            header.name.ends_with("__incan_original") || header.name.starts_with("__incan_static_init_")
        })
        .map(|(position, _)| position)
        .rev()
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 4);
    let opened = checked.executables.opened()?;
    for position in selected {
        assert!(checked.checked_input(position)?.is_some());
        let header = &headers[position];
        let function = checked.claim_from(position, &tables)?;
        assert!(header.matches(&function));
        let eager = eager
            .functions
            .iter()
            .find(|frame| frame.name == header.name)
            .ok_or("missing eager decorator frame")?;
        assert_eq!(postcard::to_allocvec(&**function)?, postcard::to_allocvec(&**eager)?);
        assert_eq!(
            checked.executables.opened()?,
            opened,
            "a claim opened an executable again"
        );
    }
    Ok(())
}

/// Literal cells, the computed runner, and a checked runtime call declare their inputs before any frame is claimed.
#[test]
fn static_runner_and_initializer_are_independent_checked_recipes() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def seed() -> int:\n    print()\n    return 17\n\nstatic VALUE: int = seed()\n",
        "static ITEMS: list[int] = [1, 2]\n",
        "static COUNTS: dict[str, int] = {\"row\": 2}\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    issue_fixture(directory, source)?;
    let (tables, headers, checked) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan(directory, source, "library", &[])?;
    assert_eq!(tables.statics, eager.statics);
    assert_eq!(tables.externals, eager.externals);
    assert_eq!(headers.len(), 5);
    assert!(
        headers
            .iter()
            .map(|header| header.name.as_str())
            .eq(eager.functions.iter().map(|frame| frame.name.as_str()))
    );
    // Only the callable and the computed initializer have an executable. The other three frames are generated.
    assert_eq!(checked.executables.opened()?, 2);
    for position in [4, 3, 1, 2, 0] {
        assert!(checked.checked_input(position)?.is_some());
        let function = checked.claim_from(position, &tables)?;
        assert!(headers[position].matches(&function));
        assert_eq!(
            postcard::to_allocvec(&**function)?,
            postcard::to_allocvec(&*eager.functions[position])?
        );
        assert_eq!(checked.executables.opened()?, 2, "a claim opened an executable again");
    }
    assert_eq!(
        &*checked.requested.lock().map_err(|why| why.to_string())?,
        &[4, 3, 1, 2, 0]
    );
    verify_static_native_operations()
}

/// Demand checked cell bodies, including the two initialization calls and the guarded aggregate paths.
fn verify_static_native_operations() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{CalleeKind, PlanType, TerminatorKind};

    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture(path, STATIC_OPERATIONS)?;
    let (tables, headers, checked) = prepare_frames(path, "program", &[])?;
    let calls = |name: &str| -> Result<Vec<CalleeKind>, Box<dyn std::error::Error>> {
        let position = headers
            .iter()
            .position(|header| header.name.ends_with(name) || header.name.starts_with(name))
            .ok_or_else(|| format!("no checked static fixture body for {name}"))?;
        assert!(checked.checked_input(position)?.is_some());
        let body = checked.claim_from(position, &tables)?;
        Ok(body
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call(callee, ..) => Some(callee.kind.clone()),
                _ => None,
            })
            .collect())
    };
    let selects = |selected: &[CalleeKind], external: &str| {
        selected.iter().any(|callee| {
            matches!(callee, CalleeKind::External(path) | CalleeKind::Instantiated(path, ..) if path == external)
        })
    };
    for (body, dependencies) in [
        (
            "__incan_init_module_statics_",
            &["begin_unit_module_initialization", "end_unit_module_initialization"][..],
        ),
        (
            "main",
            &[
                "read_static_bool_in_unit",
                "read_static_float_in_unit",
                "read_static_int_in_unit",
            ][..],
        ),
        (
            "update",
            &[
                "write_static_bool_in_unit",
                "write_static_float_in_unit",
                "write_static_int_in_unit",
            ][..],
        ),
        ("own_baked_bytes", &["own_static_bytes"][..]),
    ] {
        let selected = calls(body)?;
        for dependency in dependencies {
            let external = format!("incan_native_runtime::{dependency}");
            assert!(selects(&selected, &external), "{body} did not select {external}");
            println!("checked-native-body\t{body}\t{external}");
        }
        for cell in &tables.statics {
            let measure = match cell.ty {
                PlanType::String => None,
                PlanType::List(..) => Some("incan_native_runtime::length_list"),
                PlanType::Set(..) => Some("incan_native_runtime::length_set"),
                PlanType::Dict(..) => Some("incan_native_runtime::length_dict"),
                _ => continue,
            };
            if body == "update" {
                let operation = CalleeKind::StaticStore(cell.slot);
                assert!(selected.contains(&operation), "{body} did not select {operation:?}");
                println!("checked-native-body\t{body}\t{operation:?}\t{:?}", cell.ty);
            }
            if body == "main" {
                // Owned text and collections are observed in their storage under the static's guard.
                let load = CalleeKind::StaticLoad(cell.slot);
                assert!(!selected.contains(&load), "{body} copied {:?}", cell.ty);
                let mut guarded = Vec::new();
                let mut observed = false;
                for callee in &selected {
                    if let CalleeKind::StaticMethod(slot, accessor) = callee
                        && *slot == cell.slot
                    {
                        observed = true;
                        guarded.extend(calls(accessor)?);
                    }
                }
                assert!(observed, "{body} did not observe {:?} under its guard", cell.ty);
                if let Some(measure) = measure {
                    assert!(selects(&guarded, measure), "{body} did not select {measure}");
                    println!("checked-native-body\t{body}\t{measure}\t{:?}", cell.ty);
                } else {
                    assert!(!selects(&selected, "incan_native_runtime::read_static_text_in_unit"));
                }
            }
        }
    }
    Ok(())
}
