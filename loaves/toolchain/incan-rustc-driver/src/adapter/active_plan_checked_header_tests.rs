//! Count the checked bodies a build lowers when an earlier build stored what the unit's frames declare.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use incan_lowering::{
    BodyCustody, BodyReaders, CheckedDeclarationAttempt, CheckedExecutableIdentity, NamespaceBodyDemand,
    NamespaceExecutableSource, NativeFrameStores, OrdinaryDeclarationTables, PreparedOrdinaryFrames, RecordedLayouts,
    ResidentExecutables, SourceInputs,
};
use incan_mir_plan_native::{PositionedFunction, decode_lowering_event};
use incan_semantics_core::body_ir::{Body, BodyIrModule, DefaultComputation, LoafCallable, RuntimeCallableBinding};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::semantic_digest::body_semantic_digest;
use incan_semantics_core::{CanonicalSymbolId, SymbolNamespace};

use super::{admit_fixture, check_fixture_for, fixture_static_exports};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// One unit with an ordinary, a lifted, a decorated and a static frame, two instances of one generic method, and one of
/// a generic function.
const UNIT: &str = concat!(
    "pub model Shelf[T]:\n    pub item: T\n\n",
    "    pub def held(self) -> T:\n        return self.item\n\n",
    "def first(value: int) -> int:\n    return value + 1\n\n",
    "pub static START: int = first(4)\n\n",
    "def unchanged(func: Callable[(int) -> int]) -> Callable[(int) -> int]:\n    return func\n\n",
    "@unchanged\ndef double(value: int) -> int:\n    return 2 * value\n\n",
    "pub def lifted(offset: int) -> int:\n",
    "    add: Callable[(int) -> int] = (amount) => amount + offset\n",
    "    return add(1)\n\n",
    "pub def identity[T](value: T) -> T:\n    return value\n\n",
    "pub def held_values() -> str:\n",
    "    count = identity[int](Shelf[int](item=1).held())\n",
    "    if count == 1:\n        return Shelf[str](item=\"one\").held()\n",
    "    return \"none\"\n\n",
    "pub def doubled(value: int) -> int:\n    return double(value) + 7\n\n",
);
/// The entry that a program adds to the unit.
const MAIN: &str = "def main() -> int:\n    print(held_values())\n    return doubled(lifted(1)) + START\n";

/// Name each executable that lowering reads, once for each read.
#[derive(Debug)]
struct ReadLog {
    source: Arc<ResidentExecutables>,
    read: Mutex<Vec<String>>,
}

impl NamespaceExecutableSource for ReadLog {
    /// Route the exact checked role to the unit's own bodies.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.source.includes(frame, role)
    }

    /// Lend the same identity as the unit's own bodies.
    fn identity<'a>(&'a self, body: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.source.identity(body)
    }

    /// Lend the same identity of one role as the unit's own bodies.
    fn identity_for_role<'a>(
        &'a self,
        body: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        self.source.identity_for_role(body, role)
    }

    /// Count the readers where the unit does.
    fn count_readers(&self, frame: &Body, role: CheckedBodyRole, readers: BodyReaders) -> Result<(), String> {
        self.source.count_readers(frame, role, readers)
    }

    /// Record the frame whose executable lowering reads now.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let read = format!("{:?} {}", demand.role(), frame.name);
        self.read.lock().map_err(|why| why.to_string())?.push(read);
        self.source.demand(frame, demand)
    }

    /// Release the shared templates where the unit does.
    fn release_templates(&self) -> Result<(), String> {
        self.source.release_templates()
    }

    /// Lend the checked declaration's separate default.
    fn source_default<'a>(&'a self, body: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        self.source.source_default(body, slot)
    }
}

/// One build's declared frames, and the executables it had read when it finished declaring them.
struct Build {
    frames: PreparedOrdinaryFrames,
    tables: OrdinaryDeclarationTables,
    log: Arc<ReadLog>,
    declared_from: Vec<String>,
}

impl Build {
    /// Declare a unit whose native state lives in one directory from build to build.
    fn declare(state: &Path, source: &str, kind: &str, module: BodyIrModule) -> TestResult<Self> {
        Self::declare_in(state, source, kind, module, Some(state.join("native")))
    }

    /// Declare a unit as a release build does, with no stored headers: only publication keeps its products.
    fn declare_published(state: &Path, source: &str, kind: &str) -> TestResult<Self> {
        Self::declare_in(state, source, kind, check(source, kind)?, None)
    }

    /// Declare a unit that keeps its frame headers in `incremental`, when it has one.
    fn declare_in(
        state: &Path,
        source: &str,
        kind: &str,
        module: BodyIrModule,
        incremental: Option<std::path::PathBuf>,
    ) -> TestResult<Self> {
        let mut module = module;
        let products = state.join("products");
        std::fs::create_dir_all(&products)?;
        std::fs::write(products.join("producer-profile"), "header test generation")?;
        let witnesses = module
            .executable_roles()
            .map(|(body, role)| {
                let owner = role.record_node(&body.direct_call_id).into_owned();
                Ok((owner, body_semantic_digest(&mut body.clone())?))
            })
            .collect::<TestResult<Vec<_>>>()?;
        let mut layouts = RecordedLayouts::default();
        let private = tempfile::tempdir_in(state)?;
        let log = Arc::new(ReadLog {
            source: admit_fixture(&mut layouts, &mut module, source, BodyCustody::Lowering)?,
            read: Mutex::default(),
        });
        layouts.supply_authored(log.clone());
        let text = |path: &Path| path.to_str().map(str::to_owned).ok_or("invalid header fixture path");
        let inputs = SourceInputs {
            files: vec![text(&state.join("lease.incn"))?],
            overflow_checks: true,
            scalar_bodies: witnesses,
            scalar_products: Some(text(&products)?),
            record_report: Some(text(&state.join("reports"))?),
            linked_static_exports: fixture_static_exports(kind, &module),
            member_owners: Arc::new(member_owners(&module)),
            recorded_layouts: Arc::new(layouts),
            ..Default::default()
        };
        let stores = NativeFrameStores {
            staging: Some(private.path().to_owned()),
            incremental,
            pages: None,
        };
        let attempt = PreparedOrdinaryFrames::start_borrowed(&[module], inputs, &[source.to_owned()], stores, 0, kind)?;
        let CheckedDeclarationAttempt::Ready(ready) = attempt else {
            return Err("header fixture asked for a runtime module".into());
        };
        let (frames, tables) = *ready;
        let declared_from = log.read.lock().map_err(|why| why.to_string())?.clone();
        Ok(Self {
            frames,
            tables,
            log,
            declared_from,
        })
    }

    /// Describe every declaration that this build gives the native session.
    fn declarations(&self) -> TestResult<Vec<String>> {
        let mut declared = vec![
            format!("{:?}", self.tables.externals),
            format!("{:?}", self.tables.models),
            format!("{:?}", self.tables.enums),
        ];
        for (position, owner) in self.frames.owners().enumerate() {
            let signature = self.frames.signature(position)?;
            let locals = self
                .frames
                .local_types(position)?
                .map(|types| types.collect::<Vec<_>>());
            declared.push(format!(
                "{owner} {} {:?} {:?} {:?} {} {:?} {:?} {:?} {} {:?} {:?} {locals:?}",
                signature.name,
                signature.parameters,
                signature.return_type,
                signature.span,
                signature.is_async,
                signature.attributes,
                signature.signature_lifetimes,
                signature.generic_loans,
                signature.retained_result_source,
                signature.native_effects.iter().collect::<Vec<_>>(),
                signature.rust_items,
            ));
        }
        Ok(declared)
    }

    /// Settle every declared function and read each one's product, then name the executables that settling read. The
    /// products of the initializers and closed instances, which follow the unit's callables, are read first.
    fn claim_all(self) -> TestResult<(Vec<Arc<PositionedFunction>>, Vec<String>)> {
        let bodies = self.frames.into_native_bodies(self.tables.source_enums, None)?;
        let settled = self.log.read.lock().map_err(|why| why.to_string())?.len();
        let mut products = Vec::new();
        for position in (0..bodies.len()).rev() {
            products.push(bodies.open(position)?.0);
        }
        let read = self.log.read.lock().map_err(|why| why.to_string())?;
        assert_eq!(read.len(), settled, "reading a product opened an executable");
        Ok((products, read[self.declared_from.len()..].to_vec()))
    }
}

/// Name each method by its declaration alone, as its namespace does, so a frame can record which instance it asks for.
fn member_owners(module: &BodyIrModule) -> BTreeMap<CanonicalSymbolId, String> {
    let members = module.bodies.iter().filter_map(|body| body.canonical.as_ref());
    members
        .filter(|member| member.namespace == SymbolNamespace::Member)
        .map(|member| (member.clone(), member.declaration_name.to_string()))
        .collect()
}

/// Check the unit's source as a program, or as the library that publishes it.
fn check(source: &str, kind: &str) -> TestResult<BodyIrModule> {
    check_fixture_for(source, (kind == "library").then_some("proof"))
}

/// Count the products that the unit's builds gave to publication.
fn published(state: &Path) -> TestResult<usize> {
    let events = std::fs::read_dir(state.join("reports"))?.collect::<Result<Vec<_>, _>>()?;
    let events = events
        .iter()
        .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "event"));
    Ok(events.count())
}

/// Declare the unit in its retained state, and again in an empty one, and require the same declarations.
fn rebuild(state: &Path, source: &str, kind: &str) -> TestResult<Build> {
    let build = Build::declare(state, source, kind, check(source, kind)?)?;
    let retained = state.with_extension("retained");
    std::fs::rename(state.join("native"), &retained)?;
    let fresh = Build::declare(state, source, kind, check(source, kind)?)?;
    assert_eq!(build.declarations()?, fresh.declarations()?, "{kind} declarations");
    std::fs::remove_dir_all(state.join("native"))?;
    std::fs::rename(&retained, state.join("native"))?;
    Ok(build)
}

/// An unchanged frame reads its stored header and lowers nothing, whatever its kind and wherever its source moved.
/// Only an edited body lowers again. What rustc is given for a stored frame is the product of a build from nothing.
#[test]
fn unchanged_frames_declare_from_their_stored_headers() -> TestResult<()> {
    for (kind, unit) in [("program", format!("{UNIT}{MAIN}")), ("library", UNIT.to_owned())] {
        let directory = tempfile::tempdir()?;
        let state = directory.path().join("unit");
        std::fs::create_dir(&state)?;
        let first = Build::declare(&state, &unit, kind, check(&unit, kind)?)?;
        for frame in [
            "first",
            "double",
            "lifted",
            "held_values",
            "doubled",
            "START",
            "identity",
        ] {
            assert!(
                first.declared_from.iter().any(|read| read.contains(frame)),
                "{kind} {frame} {:?}",
                first.declared_from
            );
        }
        let held = first.declared_from.iter().filter(|read| read.ends_with("held"));
        assert_eq!(
            held.count(),
            2,
            "one lowering for each instance: {:?}",
            first.declared_from
        );
        // Publication holds the product of each ordinary callable and closed instance. The rest is stored whole. A
        // program checks a method of each closed model it names; a library closes the method for each instance.
        let (names, instances) = match kind {
            "program" => ("double doubled first held held held_values lifted main unchanged", 1),
            _ => ("double doubled first held_values lifted unchanged", 3),
        };
        let ordinary = names
            .split(' ')
            .map(|name| format!("Callable {name}"))
            .collect::<Vec<_>>();
        assert_eq!(
            published(&state)?,
            ordinary.len() + instances,
            "{kind} published products"
        );

        // This fixture's publication lost what the first build gave it, so each of those callables lowers again.
        let unchanged = rebuild(&state, &unit, kind)?;
        assert_eq!(unchanged.declared_from, [""; 0], "{kind} unchanged");
        std::fs::remove_dir_all(state.join("reports"))?;
        let (late, mut reads) = unchanged.claim_all()?;
        reads.sort();
        assert_eq!(reads, ordinary, "{kind}");
        // An instance declared from its stored header reads nothing from publication, so it reports nothing.
        assert_eq!(published(&state)?, ordinary.len(), "{kind} published products again");
        let (fresh, reads) = first.claim_all()?;
        assert_eq!(reads, [""; 0], "{kind} settled when it was declared");
        assert!(
            late.iter().map(|body| &***body).eq(fresh.iter().map(|body| &***body)),
            "{kind} products"
        );

        // The longer body moves every declaration below it.
        let edited = unit.replace("return value + 1\n", "return value + 100\n");
        let build = rebuild(&state, &edited, kind)?;
        assert_eq!(build.declared_from, ["Callable first"], "{kind} edited");

        let moved = edited.replace("def first(", "# A note.\n# One more line.\ndef first(");
        let build = rebuild(&state, &moved, kind)?;
        assert_eq!(build.declared_from, [""; 0], "{kind} moved");
    }
    Ok(())
}

/// A stored header keeps the call its frame makes, not the runtime function that call was bound to. A build whose
/// runtime module moved the function declares the new one without lowering the caller.
#[test]
fn a_changed_runtime_module_rebinds_stored_headers() -> TestResult<()> {
    const CALLER: &str = "pub def report(value: int) -> None:\n    print(value)\n";
    const FACADE: &str = "incan_native_runtime::println_text";
    let directory = tempfile::tempdir()?;
    let mut declared = Vec::new();
    for (name, reads) in [("forward", 1), ("deliver", 0)] {
        let runtime = format!("pub def {name}(value: Borrowed[str]) -> None:\n    pass\n");
        let producer = check_fixture_for(&runtime, Some("incan_native_runtime"))?;
        let frame = producer.bodies.into_iter().find(|frame| frame.name == name);
        let linked = frame
            .and_then(|frame| LoafCallable::from_owned_frame(Box::new(frame)))
            .ok_or("missing compiled runtime declaration")?;
        let target = linked.item.clone();
        let mut module = check_fixture_for(CALLER, Some("proof"))?;
        module.runtime_callable_bindings.push(RuntimeCallableBinding {
            path: FACADE.into(),
            canonical: linked.canonical.clone(),
        });
        module.loaf_callables.push(linked);
        let build = Build::declare(directory.path(), CALLER, "library", module)?;
        assert_eq!(build.declared_from.len(), reads, "{name} {:?}", build.declared_from);
        assert!(build.tables.externals.iter().any(|external| external.path == target));
        assert!(build.tables.externals.iter().all(|external| external.path != FACADE));
        declared.push(build.declarations()?);
    }
    assert_ne!(
        declared[0], declared[1],
        "each runtime module declares its own function"
    );
    Ok(())
}

/// Publish the fixture's issued products under their ordinary keys, as Oven does after accepting the report.
fn retain_products(state: &Path) -> TestResult<usize> {
    let mut retained = 0;
    for entry in std::fs::read_dir(state.join("reports"))? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "event") {
            continue;
        }
        let event = decode_lowering_event(&std::fs::read(path)?)?;
        std::fs::write(
            state.join("products").join(format!("{}.incnfunction", event.key)),
            event.product,
        )?;
        retained += 1;
    }
    Ok(retained)
}

/// Compare a retained build with an oracle that has neither headers nor native products, at the same source path.
fn independent_rebuild(state: &Path, source: &str, kind: &str) -> TestResult<Build> {
    let build = Build::declare(state, source, kind, check(source, kind)?)?;
    let retained = tempfile::tempdir()?;
    for directory in ["native", "products"] {
        std::fs::rename(state.join(directory), retained.path().join(directory))?;
    }
    let fresh = Build::declare(state, source, kind, check(source, kind)?)?;
    assert_eq!(
        build.declarations()?,
        fresh.declarations()?,
        "independently fresh {kind} declarations"
    );
    fresh.claim_all()?;
    for directory in ["native", "products"] {
        std::fs::remove_dir_all(state.join(directory))?;
        std::fs::rename(retained.path().join(directory), state.join(directory))?;
    }
    Ok(build)
}

/// Editing a default supplier's ordinary body leaves its callers' headers and products reusable. The default computes
/// its value in local slots of its own; the supplier's later, unrelated locals are not inputs of the omitted argument,
/// so the caller still declares exactly what a fresh build does.
#[test]
fn edited_callee_keeps_unchanged_frame_declarations() -> TestResult<()> {
    let source = concat!(
        "pub def caller() -> int:\n    return select()\n\n",
        "pub def other(value: int) -> int:\n    return value + 1\n\n",
        "pub def select(value: int = len([1, 2])) -> int:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let state = directory.path();
    let first = Build::declare(state, source, "library", check(source, "library")?)?;
    assert_eq!(
        first.declared_from,
        ["Callable caller", "Callable other", "Callable select"]
    );
    first.claim_all()?;
    assert_eq!(retain_products(state)?, 3);

    let edited = source.replace("return value\n", "unused = 7\n    return value\n");
    let build = independent_rebuild(state, &edited, "library")?;
    assert_eq!(
        build.declared_from,
        ["Callable select"],
        "two unchanged headers must restore"
    );
    let (_, reads) = build.claim_all()?;
    assert!(reads.is_empty(), "unchanged products must restore: {reads:?}");
    assert_eq!(retain_products(state)?, 4);

    let repeated = Build::declare(state, &edited, "library", check(&edited, "library")?)?;
    assert!(
        repeated.declared_from.is_empty(),
        "all three unchanged headers must restore"
    );
    let (_, reads) = repeated.claim_all()?;
    assert!(reads.is_empty(), "all three unchanged products must restore: {reads:?}");
    Ok(())
}

/// The frames whose products no publication keeps: a build without stored headers lowers them every time.
const UNPUBLISHED: [&str; 3] = [
    "OriginalCallable double",
    "StaticInitializer START",
    "StaticInitializer double",
];
/// The closed instance of the generic function, named for its argument.
const IDENTITY_INSTANCE: &str = "Callable identity_3_105_110_116";

/// Run one build with no stored headers, publish its products as Oven does, and name the executables it read beside
/// the unpublished frames.
fn published_build(state: &Path, source: &str) -> TestResult<Vec<String>> {
    std::fs::create_dir_all(state.join("reports"))?;
    let build = Build::declare_published(state, source, "program")?;
    let mut read = build.declared_from.clone();
    let (_, reads) = build.claim_all()?;
    assert!(reads.is_empty(), "a frame settled after it was declared: {reads:?}");
    retain_products(state)?;
    std::fs::remove_dir_all(state.join("reports"))?;
    for frame in UNPUBLISHED {
        let position = read.iter().position(|read| read == frame);
        read.remove(position.ok_or_else(|| format!("{frame} was not lowered: {read:?}"))?);
    }
    read.sort();
    Ok(read)
}

/// A closed instance publishes its own product, so a build without stored headers reuses every instance whose generic
/// body and request are unchanged. An edit of the caller alone lowers the caller and nothing else.
#[test]
fn closed_instances_survive_a_caller_edit_without_headers() -> TestResult<()> {
    let unit = format!("{UNIT}{MAIN}");
    let directory = tempfile::tempdir()?;
    let state = directory.path();
    let first = published_build(state, &unit)?;
    assert!(first.iter().any(|read| read == IDENTITY_INSTANCE), "{first:?}");
    let unchanged = published_build(state, &unit)?;
    assert_eq!(unchanged, [""; 0], "an unchanged unit lowered again");
    let edited = unit.replace("return double(value) + 7\n", "return double(value) + 8\n");
    let caller = published_build(state, &edited)?;
    assert_eq!(caller, ["Callable doubled"], "a caller edit lowered other frames");
    Ok(())
}

/// Editing a generic body lowers each of its closed instances again, and nothing else: its callers keep their products.
#[test]
fn an_edited_generic_body_lowers_only_its_instances() -> TestResult<()> {
    let unit = format!("{UNIT}{MAIN}");
    let directory = tempfile::tempdir()?;
    let state = directory.path();
    published_build(state, &unit)?;
    let marked = "    marker = 1\n    return value\n\npub def held_values";
    let edited = unit.replace("    return value\n\npub def held_values", marked);
    assert_ne!(edited, unit);
    let generic = published_build(state, &edited)?;
    assert_eq!(generic, [IDENTITY_INSTANCE], "the generic edit lowered other frames");
    let held = unit.replace(
        "        return self.item\n",
        "        marker = 1\n        return self.item\n",
    );
    assert_ne!(held, unit);
    let member = published_build(state, &held)?;
    assert_eq!(
        member,
        ["Callable held", "Callable held"],
        "the method edit lowered other frames"
    );
    Ok(())
}

/// A callable that passes a registered Loaf function by name publishes its product like any other callable, so a build
/// without stored headers restores it instead of lowering it again. A function whose inputs the callable type takes as
/// they are is stored as the item itself; one whose published frame lends its input goes through a forwarding frame.
#[test]
fn a_callable_passing_a_loaf_function_by_name_is_published() -> TestResult<()> {
    let direct = concat!(
        "from std.primitives.crumb.scalar_cells import valid_integer_width\n\n",
        "def apply(check: Callable[(int) -> bool], width: int) -> bool:\n    return check(width)\n\n",
        "pub def shown(width: int) -> bool:\n    return apply(valid_integer_width, width)\n",
    );
    let lending = concat!(
        "from std.primitives.hex import hexlify\n\n",
        "def apply(encode: Callable[(bytes) -> str], data: bytes) -> str:\n    return encode(data)\n\n",
        "pub def shown(data: bytes) -> str:\n    return apply(hexlify, data)\n",
    );
    for source in [direct, lending] {
        let directory = tempfile::tempdir()?;
        let state = directory.path();
        std::fs::create_dir_all(state.join("reports"))?;
        let first = Build::declare_in(state, source, "library", check_linked_library(source)?, None)?;
        assert_eq!(first.declared_from, ["Callable apply", "Callable shown"]);
        first.claim_all()?;
        assert_eq!(
            published(state)?,
            2,
            "a callable passing a Loaf function by name was not published: {source}"
        );
        assert_eq!(retain_products(state)?, 2);
        std::fs::remove_dir_all(state.join("reports"))?;
        std::fs::create_dir_all(state.join("reports"))?;
        let again = Build::declare_in(state, source, "library", check_linked_library(source)?, None)?;
        assert!(again.declared_from.is_empty(), "{:?}", again.declared_from);
        let (_, reads) = again.claim_all()?;
        assert!(reads.is_empty(), "a published product lowered again: {reads:?}");
    }
    Ok(())
}

/// Check a library as its unit does before lowering: resolve the Loaf declarations its checked references name, settle
/// its shared reads against their published frames, and register their compiled callables in the unit's module.
///
/// The plain fixture check stops at the unit's own bodies. A Loaf function passed by name then reaches lowering with
/// neither a retained body nor a registered callable, and with an input access no published frame settled, which no
/// unit gives it.
fn check_linked_library(source: &str) -> TestResult<BodyIrModule> {
    use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};

    let owner = vec!["lease".to_owned()];
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let parsed = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let loaves = crate::adapter::fixture_prelude::selected()?;
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_loaves(loaves.clone());
    checker.set_current_module_path(Some(owner.clone()));
    checker.set_current_package_identity(Some("proof".to_owned()));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let requested =
        incan_driver::body_ir::checked_package_roots(&[(owner.as_slice(), checker.type_info())], Some("proof"));
    let resolved = incan_frontend::executable_resolution::resolve_loaf_declarations(
        &loaves,
        &requested,
        &std::collections::BTreeSet::new(),
    )
    .map_err(|error| format!("{error:?}"))?;
    let dependencies = resolved.modules;
    if dependencies.iter().any(|linked| !linked.bodies.is_empty()) {
        return Err("a linked dependency body would need its own module in this fixture".into());
    }
    let providers = ProviderOperationCatalog::new();
    let mut module = build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::new(&dependencies, &[]),
            provider_operations: &providers,
            registry_package: None,
            library_package: Some("proof"),
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    );
    module.string_conversion_contract = incan_frontend::body_ir::compilation_string_conversion_contract(
        [&parsed],
        &loaves,
        &std::collections::BTreeSet::new(),
    )
    .ok_or("unsupported fixture string conversion contract identity")?;
    for linked in dependencies {
        module.loaf_callables.extend(linked.loaf_callables);
    }
    Ok(module)
}
