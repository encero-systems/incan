//! Native adapter fixtures and supported build profiles.

use super::{OutputScope, PrivateOutput, UnitKind, debuginfo, native_incremental, optimization_level, split_debuginfo};
use crate::native_timing::Timing;
use std::path::{Path, PathBuf};

const FIXTURE_OVEN_VARIABLE: &str = "INCAN_TEST_OVEN";
const FIXTURE_HOME_VARIABLE: &str = "INCAN_TEST_HOME";
const FIXTURE_STDLIB_VARIABLE: &str = "INCAN_TEST_STDLIB";
const FIXTURE_DESCRIBER_CODE: &str = "INCAN-C0019";

const CALLABLE_LENDING_SOURCE: &str = r#"def twice(callback: Callable[(int) -> bool]) -> bool:
    if callback(3):
        return callback(5)
    return false

pub def forward(callback: Callable[(int) -> bool]) -> bool:
    return twice(callback)

pub def read(value: Borrowed[int]) -> bool:
    show: Callable[(int) -> bool] = (item) => value < item
    if show(1):
        return true
    return twice(show)

class Cart:
    """Own the list the closure updates."""

    pub items: list[str]

pub def add_twice(mut cart: Cart) -> None:
    """Call the same writable closure twice."""
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(item)
    add("plum")
    add("fig")
    println(cart.items)

def call_twice(callback: Callable[(str) -> None]) -> None:
    """Invoke the callback twice without retaining it."""
    callback("plum")
    callback("fig")

pub def forward_twice(mut cart: Cart) -> None:
    """Observe the list after the forwarded writable callable's final use."""
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(item)
    call_twice(add)
    call_twice(add)
    println(cart.items)

pub def forward_in_one_arm(mut cart: Cart, flag: bool) -> None:
    """Read the owner after forwarding on one continuing arm."""
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(item)
    if flag:
        call_twice(add)
        println(cart.items)

def make_transform() -> Callable[(str) -> str]:
    """Return a callable whose environment the caller owns."""
    suffix = 1
    return (item) => f"{item}-{suffix}"

def after_mixed_capture() -> None:
    """Mark the interval after the loan ends but before owner cleanup."""
    println("after mixed capture")

def after_mixed_scope() -> None:
    """Mark the first statement after both local bindings have left scope."""
    println("after mixed scope")

pub def mixed_direct(mut cart: Cart, flag: bool) -> None:
    if flag:
        transform = make_transform()
        mut items = cart.items
        add: Callable[(str) -> None] = (item) => items.append(transform(item))
        add("plum")
        println(cart.items)
        after_mixed_capture()
    after_mixed_scope()

pub def mixed_forwarded(mut cart: Cart, flag: bool) -> None:
    transform = make_transform()
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(transform(item))
    if flag:
        call_twice(add)
        println(cart.items)
    after_mixed_capture()

pub def mixed_repeated(mut cart: Cart, count: int) -> None:
    transform = make_transform()
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(transform(item))
    for _iteration in range(count):
        call_twice(add)
    add("final")
    println(cart.items)
    after_mixed_capture()

def admit_update(callback: Callable[(str) -> None]) -> bool:
    callback("guard")
    return true

pub def mixed_guard(mut cart: Cart, flag: bool) -> None:
    transform = make_transform()
    mut items = cart.items
    add: Callable[(str) -> None] = (item) => items.append(transform(item))
    match flag:
        true if admit_update(add) => println(cart.items)
        _ => println(cart.items)
    after_mixed_capture()

pub def owned(limit: int) -> bool:
    """Call an erased closure that captures an owned scalar."""
    permits: Callable[(int) -> bool] = (item) => limit < item
    return permits(5)

pub def tuple_result(value: int) -> tuple[int, Option[int]]:
    """Return a captured scalar in a tuple through an erased callback."""
    callback: Callable[() -> tuple[int, Option[int]]] = () => (value, Some(value))
    return callback()

pub def nested_result(value: int) -> Option[Result[tuple[int, Option[int]], str]]:
    """Keep the nested result carrier through a captured callback."""
    callback: Callable[() -> Option[Result[tuple[int, Option[int]], str]]] = () => Some(Ok((value, Some(value))))
    return callback()

pub def frozen_result(value: FrozenList[int]) -> FrozenList[int]:
    """Copy a frozen handle as an ordinary function result."""
    callback: Callable[() -> FrozenList[int]] = () => value
    return callback()

"#;

/// The issued artifacts of an ordinary Oven build, read directly from its existing report.
#[derive(serde::Deserialize)]
struct NativeFixtureBuild {
    artifacts: Vec<NativeFixtureArtifact>,
}

/// One output whose kind and exact location are owned by Oven, not reconstructed by the fixture.
#[derive(serde::Deserialize)]
struct NativeFixtureArtifact {
    kind: String,
    path: PathBuf,
}

/// The store folder reported by Oven; its remaining inventory fields are skipped during decoding.
#[derive(serde::Deserialize)]
struct NativeFixtureStore {
    store: PathBuf,
}

/// Compile direct writable, lent shared, and cloneable erased callable environments.
#[test]
fn callable_lending_preserves_native_capture_access() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
    use incan_frontend::{lexer, parser, typechecker::TypeChecker};
    use incan_lowering::{PlanAdmissions, SourceInputs, UnitPlanning, unit_plan};

    verify_fixture_producer_selection()?;
    let source = CALLABLE_LENDING_SOURCE;
    let directory = tempfile::tempdir()?;
    let project = directory.path();
    let file = project.join("src/lib.incn");
    std::fs::create_dir(project.join("src"))?;
    std::fs::write(
        project.join("loaf.toml"),
        "[project]\nname = \"callable_lending\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(&file, source)?;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(super::fixture_prelude::selected()?);
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    let module = build_body_ir_module(
        &program,
        &[],
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    );
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec![file.to_string_lossy().into_owned()],
        ..Default::default()
    };
    let UnitPlanning::Complete(Some(plan)) = unit_plan(
        &[module],
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut PlanAdmissions::default(),
    )?
    else {
        return Err("missing native callable plan".into());
    };
    assert_callable_environments(&plan)?;
    for name in ["mixed_direct", "mixed_forwarded", "mixed_repeated", "mixed_guard"] {
        assert_mixed_callable_owner(&plan, name)?;
    }
    assert!(
        plan.externals
            .iter()
            .any(|external| external.path == "incan_native_runtime::append_list"),
        "missing the native list append"
    );
    let output = native_fixture_command(&native_fixture_oven()?)?
        .current_dir(project)
        .arg("build")
        .arg(&file)
        .args(["--profile", "release", "--report", "json"])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "could not build callable fixture: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let report: NativeFixtureBuild = serde_json::from_slice(&output.stdout)?;
    let [archive] = report.artifacts.as_slice() else {
        return Err("the callable fixture build must issue exactly one archive".into());
    };
    assert_eq!(archive.kind, "library");
    assert!(
        archive.path.is_file(),
        "missing callable archive: {}",
        archive.path.display()
    );
    Ok(())
}

/// Identify the caller's owned payload and its copied view in the writable environment constructor.
fn assert_mixed_callable_owner(plan: &crate::plan::Plan, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plan::{CalleeKind, OperandKind, PlanType, Projection, RvalueKind, StatementKind, TerminatorKind};

    let frame = plan
        .functions
        .iter()
        .find(|function| function.name == name)
        .ok_or(name)?;
    let prefix = format!("__incan_closure_{name}_");
    let constructor = plan
        .functions
        .iter()
        .find(|function| function.name.starts_with(&prefix) && function.name.ends_with("_new"))
        .ok_or("missing mixed environment constructor")?;
    assert!(
        matches!(constructor.return_type, PlanType::ExclusiveClosure(_)),
        "{name}"
    );
    assert!(
        constructor
            .parameters
            .iter()
            .any(|capture| crate::plan::exclusive_capture(&capture.ty)),
        "{name}"
    );
    let slot = constructor
        .parameters
        .iter()
        .position(|capture| matches!(capture.ty, PlanType::ClosureRef(_)))
        .ok_or("mixed environment must borrow the callable owner")?;
    let (view, environment, continued, cleanup) = frame
        .blocks
        .iter()
        .find_map(|block| {
            let TerminatorKind::Call(callee, arguments, environment, continued, unwind) = &block.terminator.kind else {
                return None;
            };
            let (CalleeKind::Planned(callee), crate::plan::Unwind::Cleanup(cleanup)) = (&callee.kind, unwind) else {
                return None;
            };
            if callee != &constructor.name {
                return None;
            }
            match &arguments.get(slot)?.kind {
                OperandKind::Copy(view) => Some((view.local, environment.local, *continued, *cleanup)),
                _ => None,
            }
        })
        .ok_or("missing mixed environment call with borrowed capture and cleanup")?;
    let owner = frame
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .find_map(|statement| match &statement.kind {
            StatementKind::Assign(result, value) if result.local == view => match &value.kind {
                RvalueKind::ClosureObject(owner) if owner.projection == Projection::Whole => Some(owner.local),
                _ => None,
            },
            _ => None,
        })
        .ok_or("missing whole callable owner for mixed environment")?;
    let owner_local = usize::try_from(owner)
        .ok()
        .and_then(|owner| frame.locals.get(owner))
        .ok_or("missing callable owner local for mixed environment")?;
    assert!(matches!(owner_local.ty, PlanType::Closure(_)), "{name}");
    assert_mixed_callable_drops(frame, environment, owner, continued, cleanup)
}

/// Follow both constructor outcomes and all continuing paths. The owner outlives the loan on normal and call
/// unwind edges, including the carried state across a loop backedge.
fn assert_mixed_callable_drops(
    frame: &crate::plan::Function,
    environment: i64,
    owner: i64,
    continued: i64,
    cleanup: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plan::{CalleeKind, OperandKind, Projection, RvalueKind, StatementKind, TerminatorKind, Unwind};

    let mut pending = vec![
        (continued, Some(environment), true, false),
        (cleanup, None, true, false),
    ];
    let mut visited = std::collections::HashSet::new();
    let mut saw_return = false;
    let mut saw_unwind = false;
    while let Some((index, mut environment_live, mut owner_live, mut marked)) = pending.pop() {
        if !visited.insert((index, environment_live, owner_live, marked)) {
            continue;
        }
        let block = usize::try_from(index)
            .ok()
            .and_then(|index| frame.blocks.get(index))
            .ok_or("missing mixed closure block")?;
        // The checked expression first initializes a temporary, then moves its environment to its binding.
        for statement in &block.statements {
            if let StatementKind::Assign(destination, value) = &statement.kind
                && let RvalueKind::Use(operand) = &value.kind
                && let OperandKind::Move(source) = &operand.kind
                && Some(source.local) == environment_live
            {
                assert_eq!(source.projection, Projection::Whole);
                assert_eq!(destination.projection, Projection::Whole);
                environment_live = Some(destination.local);
            }
        }
        match &block.terminator.kind {
            TerminatorKind::Goto(target) => pending.push((*target, environment_live, owner_live, marked)),
            TerminatorKind::SwitchBool(_, no, yes) => {
                pending.push((*no, environment_live, owner_live, marked));
                pending.push((*yes, environment_live, owner_live, marked));
            }
            TerminatorKind::AssertOverflow(_, _, _, _, target, unwind) => {
                pending.push((*target, environment_live, owner_live, marked));
                if let Unwind::Cleanup(target) = unwind {
                    pending.push((*target, environment_live, owner_live, marked));
                }
            }
            TerminatorKind::Call(callee, _, _, target, unwind) => {
                if matches!(&callee.kind, CalleeKind::CallExclusiveClosure(_))
                    || matches!(&callee.kind, CalleeKind::Planned(name) if name == "call_twice" || name == "admit_update")
                {
                    assert!(
                        environment_live.is_some() && owner_live,
                        "{} lost a live environment between calls",
                        frame.name
                    );
                }
                if matches!(&callee.kind, CalleeKind::Planned(name) if name == "after_mixed_capture") {
                    assert!(
                        environment_live.is_none() && owner_live,
                        "{} bypassed mixed capture separation",
                        frame.name
                    );
                    marked = true;
                }
                if matches!(&callee.kind, CalleeKind::Planned(name) if name == "after_mixed_scope") {
                    assert!(
                        marked && !owner_live,
                        "{} keeps the callable beyond its scope",
                        frame.name
                    );
                }
                pending.push((*target, environment_live, owner_live, marked));
                if let Unwind::Cleanup(target) = unwind {
                    pending.push((*target, environment_live, owner_live, marked));
                }
            }
            TerminatorKind::Drop(place, target, _) => {
                if Some(place.local) == environment_live {
                    assert!(owner_live, "{} destroys the loan out of order", frame.name);
                    environment_live = None;
                }
                if place.local == owner {
                    assert!(
                        owner_live && environment_live.is_none() && (block.cleanup || marked),
                        "{} destroys the callable owner outside its cleanup edge",
                        frame.name
                    );
                    owner_live = false;
                }
                pending.push((*target, environment_live, owner_live, marked));
            }
            TerminatorKind::Return => {
                assert!(
                    marked && environment_live.is_none() && !owner_live,
                    "{} misses normal cleanup",
                    frame.name
                );
                saw_return = true;
            }
            TerminatorKind::UnwindResume => {
                assert!(
                    environment_live.is_none() && !owner_live,
                    "{} misses unwind cleanup",
                    frame.name
                );
                saw_unwind = true;
            }
            TerminatorKind::Unreachable => {}
            _ => return Err(format!("unexpected mixed closure edge in {}", frame.name).into()),
        }
    }
    assert!(saw_return && saw_unwind, "{} needs normal and unwind exits", frame.name);
    Ok(())
}

/// Find the explicit fixture provider home or the test's existing home without inferring one from its Oven executable.
pub(super) fn native_fixture_home() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let selected_path = |variable| {
        std::env::var_os(variable)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    selected_path(FIXTURE_HOME_VARIABLE)
        .or_else(|| selected_path("INCAN_HOME"))
        .or_else(|| {
            ["HOME", "USERPROFILE"]
                .into_iter()
                .find_map(selected_path)
                .map(|home| home.join(".incan"))
        })
        .ok_or_else(|| "no Incan home for the callable fixture".into())
}

/// Choose an exact explicit fixture executable or the existing engine's sibling; an absent selection keeps the home
/// default.
fn selected_fixture_oven(explicit: Option<PathBuf>, engine: Option<PathBuf>) -> Option<PathBuf> {
    explicit.filter(|path| !path.as_os_str().is_empty()).or_else(|| {
        engine
            .filter(|path| !path.as_os_str().is_empty())
            .map(|path| path.with_file_name(format!("oven{}", std::env::consts::EXE_SUFFIX)))
    })
}

/// Select the fixture Oven independently of the seed compiler, refusing unavailable explicit producer contexts.
pub(super) fn native_fixture_oven() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let explicit = std::env::var_os(FIXTURE_OVEN_VARIABLE).filter(|path| !path.is_empty());
    if std::env::var_os(FIXTURE_HOME_VARIABLE).is_some_and(|home| !home.is_empty()) && explicit.is_none() {
        return Err(format!(
            "{FIXTURE_DESCRIBER_CODE}: {FIXTURE_HOME_VARIABLE} selects a fixture home without an Oven; \
             set {FIXTURE_OVEN_VARIABLE} to its qualified current Oven"
        )
        .into());
    }
    let oven = match selected_fixture_oven(
        explicit.map(PathBuf::from),
        std::env::var_os("OVEN_ENGINE_BINARY").map(PathBuf::from),
    ) {
        Some(selected) => selected,
        None => native_fixture_home()?.join(format!("bin/oven{}", std::env::consts::EXE_SUFFIX)),
    };
    let oven = std::path::absolute(oven)?;
    if !oven.is_file() {
        return Err(format!(
            "{FIXTURE_DESCRIBER_CODE}: fixture Oven {} is not a file; set {FIXTURE_OVEN_VARIABLE} to a qualified current Oven",
            oven.display()
        )
        .into());
    }
    Ok(oven)
}

/// Pair fixture-only child commands with an explicitly selected provider home; no home is inferred from an executable.
fn fixture_oven_command(oven: &Path, home: Option<&Path>, stdlib: Option<&Path>) -> std::process::Command {
    let mut command = std::process::Command::new(oven);
    if let Some(home) = home {
        command
            .env("INCAN_HOME", home)
            .env("SELFBUILD_HOME", home)
            .env("INCAN_BAKERY", home.join("bakery"))
            .env("SELFBUILD_OVEN", oven)
            .env("OVEN_ENGINE_BINARY", oven)
            .env("SELFBUILD_SEED_DRIVER_HOME", "");
        for name in ["INCAN_STDLIB", "SELFBUILD_STDLIB", "SELFBUILD_HELPER_HOME", "DEV8_LANE"] {
            command.env_remove(name);
        }
        if let Some(stdlib) = stdlib {
            command.env("INCAN_STDLIB", stdlib).env("SELFBUILD_STDLIB", stdlib);
        }
    }
    command
}

/// Use one selected fixture context for description, store discovery and builds while retaining the caller's compiler
/// context.
fn native_fixture_command(oven: &Path) -> Result<std::process::Command, Box<dyn std::error::Error>> {
    let home = std::env::var_os(FIXTURE_HOME_VARIABLE)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    if let Some(home) = &home
        && !home.is_dir()
    {
        return Err(format!(
            "{FIXTURE_DESCRIBER_CODE}: fixture home {} is not a directory; \
             set {FIXTURE_HOME_VARIABLE} to the selected Oven's qualified provider home",
            home.display()
        )
        .into());
    }
    let stdlib = std::env::var_os(FIXTURE_STDLIB_VARIABLE)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    if let Some(stdlib) = &stdlib {
        if home.is_none() {
            return Err(format!(
                "{FIXTURE_DESCRIBER_CODE}: {FIXTURE_STDLIB_VARIABLE} selects {} without a fixture home; \
                 set {FIXTURE_HOME_VARIABLE} to the selected Oven's qualified provider home",
                stdlib.display()
            )
            .into());
        }
        if !stdlib.is_dir() {
            return Err(format!(
                "{FIXTURE_DESCRIBER_CODE}: fixture standard library {} is not a directory; \
                 set {FIXTURE_STDLIB_VARIABLE} to the selected Oven's qualified standard sources",
                stdlib.display()
            )
            .into());
        }
    }
    Ok(fixture_oven_command(oven, home.as_deref(), stdlib.as_deref()))
}

/// Refuse the seed's older JSON output without decoding it; the ordinary unit reader still validates current records.
fn refuse_json_fixture_description(oven: &Path, description: &[u8]) -> Result<(), String> {
    if description.iter().copied().find(|byte| !byte.is_ascii_whitespace()) == Some(b'{') {
        return Err(format!(
            "{FIXTURE_DESCRIBER_CODE}: unit-describing Oven {} returned JSON; this compiler requires Crumb bytes or COMIC text; \
             set {FIXTURE_OVEN_VARIABLE} to a qualified current Oven, {FIXTURE_HOME_VARIABLE} when its provider home differs \
             and {FIXTURE_STDLIB_VARIABLE} when that home has no installed standard sources",
            oven.display()
        ));
    }
    Ok(())
}

/// Extend the callable fixture with race-free producer selection, child-context and obsolete-output controls.
fn verify_fixture_producer_selection() -> Result<(), Box<dyn std::error::Error>> {
    // ---- Selection: an explicit name wins and the compatible default remains available. ----
    assert_eq!(
        selected_fixture_oven(
            Some(PathBuf::from("qualified/describer")),
            Some(PathBuf::from("seed/incan"))
        ),
        Some(PathBuf::from("qualified/describer"))
    );
    assert_eq!(
        selected_fixture_oven(None, Some(PathBuf::from("current/incan"))),
        Some(PathBuf::from("current").join(format!("oven{}", std::env::consts::EXE_SUFFIX)))
    );
    assert_eq!(
        selected_fixture_oven(Some(PathBuf::new()), Some(PathBuf::from("current/incan"))),
        Some(PathBuf::from("current").join(format!("oven{}", std::env::consts::EXE_SUFFIX)))
    );
    assert_eq!(selected_fixture_oven(None, None), None);

    // ---- Context: the explicit home owns every fixture child, without changing the parent environment. ----
    let oven = Path::new("qualified/describer");
    let home = Path::new("fixture-home");
    let command = fixture_oven_command(oven, Some(home), None);
    assert_eq!(command.get_program(), oven.as_os_str());
    let environment: std::collections::BTreeMap<_, _> = command.get_envs().collect();
    for name in ["INCAN_HOME", "SELFBUILD_HOME"] {
        assert_eq!(
            environment.get(std::ffi::OsStr::new(name)),
            Some(&Some(home.as_os_str()))
        );
    }
    for name in ["OVEN_ENGINE_BINARY", "SELFBUILD_OVEN"] {
        assert_eq!(
            environment.get(std::ffi::OsStr::new(name)),
            Some(&Some(oven.as_os_str()))
        );
    }
    assert_eq!(
        environment.get(std::ffi::OsStr::new("INCAN_BAKERY")),
        Some(&Some(home.join("bakery").as_os_str()))
    );
    assert_eq!(
        environment.get(std::ffi::OsStr::new("SELFBUILD_SEED_DRIVER_HOME")),
        Some(&Some(std::ffi::OsStr::new("")))
    );
    for name in ["INCAN_STDLIB", "SELFBUILD_STDLIB", "SELFBUILD_HELPER_HOME", "DEV8_LANE"] {
        assert_eq!(environment.get(std::ffi::OsStr::new(name)), Some(&None));
    }
    assert!(fixture_oven_command(oven, None, None).get_envs().next().is_none());
    let stdlib = Path::new("qualified/standard-sources");
    let sourced = fixture_oven_command(oven, Some(home), Some(stdlib));
    let environment: std::collections::BTreeMap<_, _> = sourced.get_envs().collect();
    for name in ["INCAN_STDLIB", "SELFBUILD_STDLIB"] {
        assert_eq!(
            environment.get(std::ffi::OsStr::new(name)),
            Some(&Some(stdlib.as_os_str()))
        );
    }

    // ---- Output: JSON is refused early; current prefixes still reach the authoritative unit reader. ----
    let refusal = refuse_json_fixture_description(oven, b" \n{\"source\":\"old\"}")
        .err()
        .ok_or("old JSON description was accepted")?;
    assert!(
        refusal.contains(FIXTURE_DESCRIBER_CODE)
            && refusal.contains("qualified/describer")
            && refusal.contains(FIXTURE_OVEN_VARIABLE)
    );
    refuse_json_fixture_description(oven, b"CRMB")?;
    refuse_json_fixture_description(oven, b"unit_descriptor << (")?;
    Ok(())
}

/// Ask the describing Oven for its store folder, whose layout belongs to that executable's generation.
pub(super) fn native_fixture_bakery() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let oven = native_fixture_oven()?;
    let output = native_fixture_command(&oven)?
        .args(["bakery", "status", "--format", "json"])
        .output()
        .map_err(|error| format!("cannot ask {} for the fixture's store folder: {error}", oven.display()))?;
    if !output.status.success() {
        return Err(format!(
            "could not query the fixture's store folder: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let status: NativeFixtureStore = serde_json::from_slice(&output.stdout)?;
    if status.store.as_os_str().is_empty() {
        return Err("the describing Oven reported an empty store folder".into());
    }
    Ok(status.store)
}

/// Use the selected Oven's current unit record to admit fixture libraries, refusing older JSON before the authoritative
/// reader.
pub(crate) fn describe_native_fixture(source: &Path, profile: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let oven = native_fixture_oven()?;
    let output = native_fixture_command(&oven)?
        .arg("describe-unit")
        .arg(source)
        .args(["--unattended", "--profile", profile])
        .output()
        .map_err(|error| {
            format!(
                "{FIXTURE_DESCRIBER_CODE}: cannot run unit-describing Oven {}: {error}; \
             set {FIXTURE_OVEN_VARIABLE} to a qualified current Oven",
                oven.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "{FIXTURE_DESCRIBER_CODE}: unit-describing Oven {} refused the fixture: {}; \
             select a qualified current pair with {FIXTURE_OVEN_VARIABLE}, {FIXTURE_HOME_VARIABLE} \
             and {FIXTURE_STDLIB_VARIABLE} when its standard sources are not installed",
            oven.display(),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    refuse_json_fixture_description(&oven, &output.stdout)?;
    Ok(output.stdout)
}

/// Check the actual native carriers and captures before compiling the fixture.
fn assert_callable_environments(plan: &crate::plan::Plan) -> Result<(), Box<dyn std::error::Error>> {
    use crate::plan::PlanType;

    let helper = plan
        .functions
        .iter()
        .find(|function| function.name == "twice")
        .ok_or("missing call-only helper")?;
    assert!(matches!(helper.parameters.as_slice(), [parameter] if matches!(parameter.ty, PlanType::LendingClosure(_))));
    for owner in ["read", "forward"] {
        let constructor_prefix = format!("__incan_borrowed_callable_{owner}_");
        let envelope = plan
            .functions
            .iter()
            .find(|function| function.name.starts_with(&constructor_prefix) && function.name.ends_with("_new"))
            .ok_or_else(|| {
                let names: Vec<_> = plan
                    .functions
                    .iter()
                    .filter_map(|function| {
                        function
                            .name
                            .starts_with("__incan_borrowed_callable_")
                            .then_some(&function.name)
                    })
                    .collect();
                format!("missing {owner} lending envelope among {names:?}")
            })?;
        assert!(
            matches!(envelope.return_type, PlanType::LendingClosure(_)),
            "{} has lending carrier {:?}",
            envelope.name,
            envelope.return_type
        );
        let [capture] = envelope.parameters.as_slice() else {
            return Err(format!("{} has {} captures", envelope.name, envelope.parameters.len()).into());
        };
        assert!(
            match owner {
                "forward" => matches!(capture.ty, PlanType::ClosureRef(_)),
                _ => matches!(capture.ty, PlanType::BorrowingClosureRef(_)),
            },
            "{} capture is {:?}",
            envelope.name,
            capture.ty
        );
    }
    let write = plan
        .functions
        .iter()
        .find(|function| function.name.starts_with("__incan_closure_add_twice_") && function.name.ends_with("_new"))
        .ok_or("missing direct writable constructor")?;
    assert!(matches!(write.return_type, PlanType::ExclusiveClosure(_)));
    assert!(
        matches!(write.parameters.as_slice(), [capture] if crate::plan::exclusive_capture(&capture.ty)),
        "direct writable constructor must retain an exclusive capture"
    );
    assert!(plan.functions.iter().any(|function| {
        function.name.starts_with("__incan_closure_owned_")
            && function.name.ends_with("_new")
            && matches!(function.return_type, PlanType::Closure(_))
            && matches!(function.parameters.as_slice(), [capture] if capture.ty == PlanType::Int)
    }));
    Ok(())
}

/// The scope of a fixture unit of `crate_name` that asks for `output`.
fn scope<'a>(crate_name: &'a str, kind: UnitKind, output: &'a Path) -> OutputScope<'a> {
    OutputScope {
        crate_name,
        kind,
        output,
        toolchain: "pinned-rustc",
    }
}

/// Prepare a fixture compile of the unit `crate_name` that asks for the output its arguments name.
fn prepare_unit(
    args: &mut Vec<String>,
    crate_name: &str,
    kind: UnitKind,
    state: Option<&Path>,
) -> Result<Option<PrivateOutput>, super::DriverError> {
    let output = PathBuf::from(&args[args.iter().position(|argument| argument == "-o").map_or(0, |at| at + 1)]);
    native_incremental(
        args,
        &scope(crate_name, kind, &output),
        "target",
        state,
        "producer",
        &[],
        &mut Timing::requested(),
    )
}

/// Only compiles that share a session wait on each other: a package's records library and each of its programs keep
/// their own private output, so one compiles while another holds its own.
#[test]
fn the_units_of_one_package_do_not_wait_on_each_other() -> Result<(), Box<dyn std::error::Error>> {
    let units = tempfile::tempdir()?;
    let root = units.path();
    let unit = |output: &str, kind| {
        let mut args = vec!["-o".to_owned(), output.to_owned()];
        prepare_unit(&mut args, "oven", kind, Some(root)).map(|held| (held, args))
    };
    let (program, program_args) = unit("/staging/one/oven", UnitKind::Program)?;
    std::thread::scope(|threads| -> Result<(), Box<dyn std::error::Error>> {
        let (prepared, done) = std::sync::mpsc::channel();
        let others = threads.spawn(move || {
            let held = [
                unit("/staging/two/second", UnitKind::Program),
                unit("/staging/three/liboven.rlib", UnitKind::Library),
            ];
            let _ = prepared.send(());
            held
        });
        let ended = done.recv_timeout(std::time::Duration::from_secs(60));
        drop(program);
        let held = others.join().map_err(|_| "a unit's compile panicked")?;
        assert!(ended.is_ok(), "a unit waited for another unit of its package");
        for result in held {
            let (held, args) = result?;
            assert!(held.is_some(), "a unit kept no private output");
            assert_ne!(
                args[1], program_args[1],
                "two units of one package share a private output"
            );
        }
        Ok(())
    })
}

/// Two builds of one program compile to the same private output whatever output each was asked for, so rustc's
/// output filenames, an input of every codegen unit, are the same between edits; one compilation holds it at a
/// time, and a second waits for it rather than compiling another way. Two builds of one library whose plans differ,
/// as after an edit, keep one crate identity and one session: the library's whole-plan metadata stays out of rustc's
/// crate identity.
#[test]
fn a_program_with_native_reuse_compiles_to_one_private_output() -> Result<(), Box<dyn std::error::Error>> {
    let units = tempfile::tempdir()?;
    let root = units.path();
    let arguments = |requested: &str| {
        vec![
            "incan-rustc-driver".to_owned(),
            "-o".to_owned(),
            requested.to_owned(),
            "lib.incn".to_owned(),
        ]
    };
    let prepare = |args: &mut Vec<String>| prepare_unit(args, "oven", UnitKind::Program, Some(root));
    let (mut first, mut second) = (arguments("/staging/one/oven"), arguments("/staging/two/oven"));
    let held = prepare(&mut first)?.ok_or("the private output is free")?;
    let incremental_arguments = |args: &[String]| {
        args.iter()
            .filter(|argument| argument.starts_with("incremental="))
            .count()
    };
    assert_eq!(incremental_arguments(&first), 1);
    std::thread::scope(|threads| -> Result<(), Box<dyn std::error::Error>> {
        let (prepared, waited) = std::sync::mpsc::channel();
        let contender = threads.spawn(move || {
            let mut contender = arguments("/staging/contender/oven");
            let held = prepare_unit(&mut contender, "oven", UnitKind::Program, Some(root));
            let _ = prepared.send(());
            held.map(|held| (held.is_some(), contender))
        });
        assert!(
            waited.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
            "a second compile of the unit went on while the first held its output"
        );
        drop(held);
        let (kept, contender) = contender.join().map_err(|_| "the waiting compile panicked")??;
        assert!(kept, "the waiting compile did not hold the output");
        assert_eq!(contender[2], first[2], "the waiting compile wrote elsewhere");
        assert_eq!(incremental_arguments(&contender), 1);
        Ok(())
    })?;
    let _again = prepare(&mut second)?.ok_or("the private output is free again")?;
    assert_eq!(first, second);
    assert!(Path::new(&first[2]).starts_with(units.path()));
    let library = |plan: &str| {
        let mut args = arguments("/staging/library/liboven_project_library.rlib");
        args.push(format!("-Cmetadata=incan-library-plan-{plan}"));
        args
    };
    let (mut before, mut after) = (library("before-edit"), library("after-edit"));
    let libraries = units.path().join("library");
    drop(prepare_unit(
        &mut before,
        "oven_project_library",
        UnitKind::Library,
        Some(&libraries),
    )?);
    drop(prepare_unit(
        &mut after,
        "oven_project_library",
        UnitKind::Library,
        Some(&libraries),
    )?);
    assert_eq!(before, after, "an edited library changed its crate identity or session");
    assert!(!before.iter().any(|argument| argument.starts_with("-Cmetadata=incan-")));
    assert_eq!(
        before
            .iter()
            .filter(|argument| argument.starts_with("metadata="))
            .count(),
        1
    );
    Ok(())
}

/// A contained compile keeps its state in the directory it was granted, wherever its exchange is: the session, the
/// private output and the prefix that a debug map leaves out. One that was granted none compiles to its own exchange
/// under the same crate identity, with no session.
#[test]
fn a_contained_program_keeps_its_native_state_only_in_its_granted_directory() -> Result<(), Box<dyn std::error::Error>>
{
    let granted = tempfile::tempdir()?;
    let compile = |exchange: &str, state: Option<&Path>| -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let mut args = vec![
            "-o".to_owned(),
            format!("{exchange}/out/products/hello"),
            format!("-Clink-arg=-Wl,-oso_prefix,{exchange}/out/"),
        ];
        prepare_unit(&mut args, "hello", UnitKind::Program, state)?;
        Ok(args)
    };
    let kept = compile("/exchange/one", Some(granted.path()))?;
    assert_eq!(
        kept,
        compile("/exchange/two", Some(granted.path()))?,
        "a new exchange changed what rustc hashes"
    );
    let own = format!("{}/", granted.path().display());
    assert!(kept[1].starts_with(&own));
    assert_eq!(kept[2], format!("-Clink-arg=-Wl,-oso_prefix,{own}"));
    assert_eq!(
        kept.iter()
            .filter(|argument| argument.starts_with(&format!("incremental={own}")))
            .count(),
        1
    );
    let without = compile("/exchange/one", None)?;
    assert_eq!(without[1], "/exchange/one/out/products/hello");
    assert_eq!(without[2], "-Clink-arg=-Wl,-oso_prefix,/exchange/one/out/");
    assert!(!without.iter().any(|argument| argument.starts_with("incremental=")));
    let identity = |args: &[String]| args.iter().find(|argument| argument.starts_with("metadata=")).cloned();
    assert!(identity(&kept).is_some());
    assert_eq!(identity(&kept), identity(&without));
    Ok(())
}

/// Rustc links an edited object of an unchanged unit without a word. A session is therefore kept only while its
/// finished files are the ones its last compile left; what a stopped compile left beside them does not count.
#[test]
fn a_damaged_incremental_session_starts_fresh() -> Result<(), Box<dyn std::error::Error>> {
    let units = tempfile::tempdir()?;
    let compile = |finish: Option<&str>| -> Result<bool, Box<dyn std::error::Error>> {
        let mut held = PrivateOutput::acquire(units.path(), "oven.abc", "oven", "abc")?;
        let session = held.incremental_session(units.path(), "oven.abc", "producer", &[])?;
        let finished = session.join("oven-crate/s-one-svh");
        let kept = finished.join("unit.o").is_file();
        held.session = Some(session);
        std::fs::create_dir_all(&finished)?;
        if let Some(object) = finish {
            std::fs::write(finished.join("unit.o"), object)?;
            held.record_session();
        }
        Ok(kept)
    };
    assert!(!compile(Some("object code"))?);
    let session = std::fs::read_dir(units.path())?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.ends_with(".rustc-incremental"))
        .ok_or("the first compile left no session")?;
    let object = units.path().join(&session).join("oven-crate/s-one-svh/unit.o");
    let working = units.path().join(&session).join("oven-crate/s-two-working");
    std::fs::create_dir(&working)?;
    std::fs::write(working.join("unit.o"), b"half an object")?;
    assert!(
        compile(Some("object code"))?,
        "a stopped compile took the finished session with it"
    );

    std::fs::write(&object, b"OBJECT CODE")?;
    std::fs::File::options()
        .write(true)
        .open(&object)?
        .set_modified(std::time::SystemTime::UNIX_EPOCH)?;
    assert!(!compile(Some("object code"))?, "an edited object was kept");
    std::fs::File::options().write(true).open(&object)?.set_len(3)?;
    assert!(!compile(Some("object code"))?, "a truncated object was kept");
    std::fs::create_dir(units.path().join(&session).join("oven-crate/s-three-svh"))?;
    std::fs::write(
        units.path().join(&session).join("oven-crate/s-three-svh/unit.o"),
        b"object",
    )?;
    assert!(!compile(Some("object code"))?, "a session no compile recorded was kept");

    let private = units.path().join(".oven.abc.rustc-output");
    std::fs::write(private.join(".sessions-v1"), b"\xff not a session")?;
    assert!(
        compile(Some("object code"))?,
        "a damaged index took the finished session with it"
    );
    std::fs::remove_file(private.join(".session-files-v1"))?;
    assert!(!compile(None)?, "a session without a record was kept");
    Ok(())
}

/// The executable reaches the requested output, and the unit objects the development link already stored by
/// content do not stay behind to be written again in place by the next build.
#[test]
fn a_private_output_publishes_its_executable_and_keeps_no_stored_objects() -> Result<(), Box<dyn std::error::Error>> {
    let (units, staging) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let held = PrivateOutput::acquire(units.path(), "oven.abc", "oven", "abc")?;
    let mut arguments = vec!["-o".to_owned(), String::new()];
    held.redirect(&mut arguments);
    let executable = Path::new(&arguments[1]).to_path_buf();
    std::fs::write(&executable, b"executable")?;
    let object = executable.with_file_name("oven.unit.rcgu.o");
    std::fs::write(&object, b"object")?;
    let requested = staging.path().join("oven");
    held.publish(&requested, true)?;
    assert_eq!(std::fs::read(&requested)?, b"executable");
    assert!(!executable.exists());
    assert!(!object.exists());
    Ok(())
}

/// A program's incremental session is named by the crates it links as well as by its crate and compiler: the same
/// linked crates name the same session; a linked crate that changed, such as a Rust facet built under another
/// `-C metadata`, names a new one, since rustc stops on a session naming a crate whose identity changed; and the
/// session named for the earlier crates is removed.
#[test]
fn a_program_s_incremental_session_is_named_by_the_crates_it_links() -> Result<(), Box<dyn std::error::Error>> {
    let (units, crates) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let library = crates.path().join("libfacet.rlib");
    std::fs::write(&library, b"facet built under one metadata")?;
    let linked = vec![("facet".to_owned(), library.clone())];
    let held = PrivateOutput::acquire(units.path(), "oven.abc", "oven", "abc")?;
    let legacy = held.incremental_session(units.path(), "oven.abc", "previous producer", &linked)?;
    let working = legacy.join("crate/session-working");
    std::fs::create_dir_all(&working)?;
    let first = held.incremental_session(units.path(), "oven.abc", "producer", &linked)?;
    assert!(first.is_dir());
    assert!(legacy.is_dir(), "the legacy session was still working");
    std::fs::remove_dir(working)?;
    let outside = units.path().join(format!(
        ".{}.rustc-incremental",
        super::component("unindexed linked generation")
    ));
    std::fs::create_dir(&outside)?;
    assert_eq!(
        held.incremental_session(units.path(), "oven.abc", "producer", &linked)?,
        first
    );
    assert!(!legacy.exists(), "the indexed legacy session finished");
    assert!(outside.is_dir(), "an entry outside the index was inspected");
    std::fs::write(&library, b"facet built under another metadata")?;
    let second = held.incremental_session(units.path(), "oven.abc", "producer", &linked)?;
    assert_ne!(second, first, "a changed linked crate kept the earlier session");
    assert!(second.is_dir());
    assert!(!first.exists(), "the session named for the earlier crates was kept");
    Ok(())
}

/// Rustc keeps a session's objects by the inputs it tracks, and a frame's tracked input is its checked meaning, not the
/// lowering that produced it. A compile under another compiler generation therefore never opens the session that
/// another generation left, even with the same linked crates: it finds none of that session's objects, and neither does
/// the development link, which looks for its predecessor's objects only in the current session. The session it left
/// is retired like any other finished session of the scope, so the scope keeps one finished session.
#[test]
fn another_compiler_generation_never_opens_the_session_one_left() -> Result<(), Box<dyn std::error::Error>> {
    let units = tempfile::tempdir()?;
    let mut held = PrivateOutput::acquire(units.path(), "oven.abc", "oven", "abc")?;
    let first = held.incremental_session(units.path(), "oven.abc", "first", &[])?;
    let finished = first.join("oven-crate/s-one-svh");
    std::fs::create_dir_all(&finished)?;
    std::fs::write(finished.join("unit.o"), b"lowered by the first generation")?;
    held.session = Some(first.clone());
    held.record_session();
    assert_eq!(held.incremental_session(units.path(), "oven.abc", "first", &[])?, first);
    assert!(
        finished.join("unit.o").is_file(),
        "the same generation lost its own session"
    );
    let second = held.incremental_session(units.path(), "oven.abc", "second", &[])?;
    assert_ne!(
        second, first,
        "another compiler generation opened the first one's session"
    );
    assert!(
        !second.join("oven-crate").exists(),
        "the second generation's session holds the first one's objects"
    );
    assert!(
        !first.exists(),
        "the first generation's finished session outlived the switch: sessions would pile up"
    );
    Ok(())
}

/// Every debug unit keeps line tables; Oven's profile table selects full debug information as an explicit flag, and
/// release units emit none.
#[test]
fn debug_metadata_follows_the_profile() {
    assert_eq!(debuginfo(true), "line-tables-only");
    assert_eq!(debuginfo(false), "0");
}

/// Only Apple targets split a development executable's debug information: elsewhere the split names would make a
/// warm and a cold build differ.
#[test]
fn split_debug_information_follows_the_target() {
    assert_eq!(
        split_debuginfo(UnitKind::Program, "2", "aarch64-apple-darwin"),
        Some("unpacked")
    );
    assert_eq!(
        split_debuginfo(UnitKind::Test, "line-tables-only", "x86_64-apple-darwin"),
        Some("unpacked")
    );
    assert_eq!(
        split_debuginfo(UnitKind::Program, "2", "x86_64-unknown-linux-gnu"),
        None
    );
    assert_eq!(
        split_debuginfo(UnitKind::Test, "line-tables-only", "aarch64-unknown-linux-gnu"),
        None
    );
    assert_eq!(split_debuginfo(UnitKind::Program, "0", "aarch64-apple-darwin"), None);
    assert_eq!(split_debuginfo(UnitKind::Library, "2", "aarch64-apple-darwin"), None);
}

/// Debug compilation remains fast while release compilation retains optimized native code.
#[test]
fn optimization_follows_unit_profile() {
    assert_eq!(optimization_level(true), "0");
    assert_eq!(optimization_level(false), "3");
}

/// A private output's compiler record is written whole under another name and renamed into place: a first claim
/// records it and leaves no staged file, the same compiler is admitted again, and another is refused.
#[test]
fn a_private_output_records_its_compiler_whole() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    super::claim_compiler(directory.path(), "abc").map_err(|error| format!("{error:?}"))?;
    assert!(std::fs::read(directory.path().join("compiler"))?.starts_with(b"CRMB"));
    assert_eq!(
        super::output_records::decode_owner(&std::fs::read(directory.path().join("compiler"))?)?,
        "abc"
    );
    assert_eq!(
        std::fs::read_dir(directory.path())?.count(),
        1,
        "a staged record was left behind"
    );
    super::claim_compiler(directory.path(), "abc").map_err(|error| format!("{error:?}"))?;
    let other = super::claim_compiler(directory.path(), "abd");
    assert!(format!("{:?}", other.err().ok_or("another compiler was admitted")?).contains("belongs to another"));
    let root = tempfile::tempdir()?;
    let output = Path::new("program");
    let first = scope("first", UnitKind::Program, output);
    let second = scope("second", UnitKind::Program, output);
    let same_placement = first.name()?;
    drop(PrivateOutput::acquire(
        root.path(),
        &same_placement,
        "program",
        &first.identity()?,
    )?);
    let refused = PrivateOutput::acquire(root.path(), &same_placement, "program", &second.identity()?);
    assert!(
        refused.is_err(),
        "one physical name admitted another complete scope identity"
    );
    Ok(())
}

/// Long crate and output identities fit every generated component, keep exact ownership and distinguish equal
/// readable prefixes. Staging paths stay outside the identity, while output, kind and compiler all separate scopes.
#[test]
fn long_native_names_keep_the_complete_scope_and_session_identity() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let public = "program".repeat(28);
    let output = PathBuf::from(&public);
    for name in [
        "a".repeat(200),
        incan_loaf_names::native_crate_name(&format!("{}name", "scope/".repeat(100))),
    ] {
        let scope = scope(&name, UnitKind::Program, &output);
        let named = scope.name()?;
        let mut args = vec!["-o".to_owned(), public.clone()];
        let mut held = native_incremental(
            &mut args,
            &scope,
            "target",
            Some(root.path()),
            &"producer".repeat(100),
            &[],
            &mut Timing::requested(),
        )?
        .ok_or("the long scope kept no private output")?;
        let session = held.session.as_deref().ok_or("the long scope kept no session")?;
        for path in [&held.path, session, held.path.parent().ok_or("no private directory")?] {
            assert!(
                path.file_name().ok_or("no generated name")?.len() <= 143,
                "{}",
                path.display()
            );
        }
        assert_eq!(
            super::output_records::decode_owner(&std::fs::read(
                held.path.parent().ok_or("no owner")?.join("compiler")
            )?)?,
            scope.identity()?
        );
        held.record_session();
        let first = session.to_owned();
        assert_eq!(
            held.incremental_session(root.path(), &scope.identity()?, &"producer".repeat(100), &[])?,
            first
        );
        let other_crate = format!("{}_", &name[..name.len() - 1]);
        assert_ne!(
            named,
            super::OutputScope {
                crate_name: &other_crate,
                ..scope
            }
            .name()?
        );
        assert_eq!(
            &named[..16],
            &super::OutputScope {
                crate_name: &other_crate,
                ..scope
            }
            .name()?[..16],
            "the two crate identities should share their decorative prefix"
        );
        let other_output = PathBuf::from(format!("{public}b"));
        assert_ne!(
            named,
            super::OutputScope {
                output: &other_output,
                ..scope
            }
            .name()?
        );
        assert_ne!(
            named,
            super::OutputScope {
                kind: UnitKind::Library,
                ..scope
            }
            .name()?
        );
        assert_ne!(
            named,
            super::OutputScope {
                toolchain: "another compiler",
                ..scope
            }
            .name()?
        );
        let new_session = held.incremental_session(root.path(), &scope.identity()?, "another producer", &[])?;
        assert_ne!(first, new_session);
        held.session = Some(new_session);
    }
    let too_long = PathBuf::from("é".repeat(128));
    let error = scope("crate", UnitKind::Program, &too_long)
        .name()
        .err()
        .ok_or("public name was shortened")?;
    assert!(error.to_string().contains("256 bytes; the limit is 255 bytes"));
    let companion = PathBuf::from(format!("{}.rust.incngraph", "x".repeat(245)));
    let error = super::output_file_name(&companion)
        .err()
        .ok_or("an overlong graph name was accepted")?;
    assert!(error.to_string().contains(&companion.to_string_lossy()[..]));
    assert!(error.to_string().contains("260 bytes; the limit is 255 bytes"));
    Ok(())
}
