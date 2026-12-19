//! Native entries for tests that take fixtures or `@parametrize` arguments.
//!
//! The native harness registers zero-argument functions, so a test that takes arguments runs through one generated
//! entry per case. Each entry sets up the test's fixtures by parameter name, passes the case's values and calls the
//! test, as 0.5.1 did: a fixture that depends on fixtures receives them as arguments, an autouse fixture runs after
//! the requested ones, a fixture's setup runs again for every parameter that names it, and `tmp_path`, `tmp_workdir`
//! and `env` are provided by the runner. A fixture that `yield`s its value becomes one stage of the entry: the
//! statements before `yield` set it up, the rest of the case runs where it yielded, and the statements after it tear
//! it down, also after a failure (`crate::test_entries`). An async test, or a test whose fixtures are async, gets an
//! async entry that awaits them.
//!
//! The entries are Incan source appended to the test file and checked with it, so diagnostics, lowering and the
//! harness see ordinary functions; an inline `module tests:` is hoisted to its file's top level for the test unit, so
//! its helpers resolve there. The file's `conftest.incn` files follow its own text (`crate::test_conftest`). The file's
//! text is otherwise unchanged except that a `yield` fixture's own declaration is blanked line for line: its stages
//! replace it, and every later line keeps its number.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::test_batch::{BATCH, BatchPlace, SessionFixture, shareable};
use crate::test_conftest::{Conftest, appended};
use crate::test_entries::{EntryWriter, PREFIX, Stage};
use crate::test_groups::{
    GROUP, Member, reached, return_type as return_type_text, shared_fixtures, shared_yields, write_group,
};
use incan_driver::session::CompilationSession;
use incan_driver::testing::types::{DiscoveryResult, FixtureInfo, ParametrizeCase, TestInfo, TestMarker};
use incan_frontend::ast::{CallArg, Declaration, DecoratorArg, Expr, FunctionDecl, ListEntry, Program, Spanned};
use incan_frontend::decorator_resolution::collect_import_aliases;
use incan_frontend::testing_markers::{TestingMarkerKind, TestingMarkerSemantics, resolve_testing_marker_kind};
use incan_lang::lang::conventions::NONE_TYPE_NAME;

/// The crate path 0.5.1's documentation imports `TestEnv` from, and the standard testing crate that provides it now.
const LEGACY_TESTING_CRATE: (&str, &str) = ("rust::incan_stdlib::testing", "rust::incan_std_testing");

/// A layout-independent report row and the test and parameter markers that apply to it.
pub(crate) struct CaseRow<'a> {
    pub(crate) test: &'a TestInfo,
    pub(crate) name: String,
    pub(crate) parameters: &'a [String],
    pub(crate) markers: &'a [TestMarker],
}

/// A case's actual registration and optional member in a generated file or batch group.
pub(crate) struct NativeEntry {
    pub(crate) entry: String,
    pub(crate) case: Option<String>,
}

/// A partition member's cases and checked text, after choosing its native layout.
pub(crate) struct NativeCases {
    pub(crate) cases: Vec<NativeEntry>,
    pub(crate) source: Option<String>,
}

/// The layout-independent syntax and fixture reach a test module keeps until its placement is known.
pub(crate) struct EntryDraft {
    combined: String,
    program: Program,
    shared_locations: Vec<(usize, usize)>,
    shared: HashSet<String>,
    roots: Vec<String>,
    rows: Vec<Vec<Row>>,
    pub(crate) sessions: Vec<SessionFixture>,
}

/// One parameter set of a parametrized test: its case id, each argument's source text by parameter name, its display
/// values and its own markers. A test without `@parametrize` has one row with no id.
#[derive(Clone, Default)]
struct Row {
    ids: Vec<String>,
    values: HashMap<String, String>,
    displays: Vec<String>,
    markers: Vec<TestMarker>,
}

/// Prepare the syntax and fixture census that are independent of the eventual partition.
pub(crate) fn draft(
    source_path: &Path,
    session: &CompilationSession,
    discovery: &DiscoveryResult,
    conftests: &[Arc<Conftest>],
    mut own: String,
    own_program: Program,
) -> Result<Option<EntryDraft>, String> {
    let shared_autouse = conftests
        .iter()
        .any(|conftest| conftest.discovery.fixtures.iter().any(|fixture| fixture.autouse));
    let needs_entries = !discovery.fixtures.is_empty()
        || shared_autouse
        || discovery.tests.iter().any(|test| !test.parameter_names.is_empty());
    let inline = !is_named_test_file(source_path) && !discovery.tests.is_empty();
    if !needs_entries && !inline {
        return Ok(None);
    }

    // ---- Prepare the text shared by both placements ----
    let own_program = if inline {
        match hoisted(&own_program, &own) {
            Some(lifted) => own = lifted,
            None if needs_entries => {
                return Err(format!(
                    "unsupported inline test fixtures or parameters in {}: `module tests:` must be the file's last declaration",
                    source_path.display()
                ));
            }
            None => return Ok(None),
        }
        parse(session, source_path, &own)?
    } else {
        own_program
    };
    let own_imports = collect_import_aliases(&own_program).into_keys().collect();
    let (shared_text, shared_locations) = appended(conftests, &discovery.fixtures, own_imports);
    let program = if shared_text.is_empty() && !own.contains(LEGACY_TESTING_CRATE.0) {
        own_program
    } else {
        own.push_str(&shared_text);
        if own.contains(LEGACY_TESTING_CRATE.0) {
            own = own.replace(LEGACY_TESTING_CRATE.0, LEGACY_TESTING_CRATE.1);
        }
        parse(session, source_path, &own)?
    };

    // ---- Discover the shared fixture reach ----
    let fixtures = fixtures_for(discovery, conftests, &shared_locations);
    let mut writer = entry_writer(&own, &program, &fixtures);
    let mut roots = Vec::new();
    for test in &discovery.tests {
        roots.extend(test.parameter_names.iter().map(String::as_str));
        roots.extend(autouse_fixtures(&fixtures, test));
    }
    writer.shared = shared_fixtures(&writer, &reached(&writer, &roots));
    let sessions = session_fixtures(&writer, conftests)?;
    let roots = roots.into_iter().map(str::to_owned).collect();
    let semantics = session
        .require_testing_marker_semantics()
        .map_err(|error| error.message)?;
    let aliases = collect_import_aliases(&program);
    let text = |node: &Spanned<Expr>| writer.text(node.span.start, node.span.end).to_string();
    let rows = discovery
        .tests
        .iter()
        .map(|test| {
            if test.parameter_names.is_empty() && autouse_fixtures(&fixtures, test).is_empty() {
                return Ok(vec![Row::default()]);
            }
            let function = writer.function(&test.function_name)?;
            rows(test, &parametrize_decorators(function, &aliases, &semantics), &text)
        })
        .collect::<Result<_, String>>()?;
    Ok(Some(EntryDraft {
        shared: writer.shared,
        sessions,
        combined: own,
        program,
        shared_locations,
        roots,
        rows,
    }))
}

/// Lend each parameter row to the census in the same order used for native registration.
pub(crate) fn census<'a>(
    discovery: &'a DiscoveryResult,
    draft: Option<&'a EntryDraft>,
) -> impl Iterator<Item = CaseRow<'a>> {
    discovery.tests.iter().enumerate().flat_map(move |(index, test)| {
        let plain = draft.is_none().then(|| CaseRow {
            test,
            name: test.function_name.clone(),
            parameters: &[],
            markers: &[],
        });
        let rows = draft.map_or(&[][..], |entries| entries.rows[index].as_slice());
        plain.into_iter().chain(rows.iter().map(move |row| CaseRow {
            test,
            name: row.name(test),
            parameters: &row.displays,
            markers: &row.markers,
        }))
    })
}

impl Row {
    /// The displayed id is independent of where the native entry registers.
    fn name(&self, test: &TestInfo) -> String {
        if self.ids.is_empty() {
            test.function_name.clone()
        } else {
            format!("{}[{}]", test.function_name, self.ids.join("-"))
        }
    }
}

/// Render case entries for the chosen placement, using the draft's already resolved fixture reach.
pub(crate) fn stage(
    source_path: &Path,
    discovery: &DiscoveryResult,
    conftests: &[Arc<Conftest>],
    draft: Option<&EntryDraft>,
    place: Option<BatchPlace<'_>>,
) -> Result<NativeCases, String> {
    let Some(draft) = draft else {
        return Ok(NativeCases {
            cases: discovery.tests.iter().map(plain_entry).collect(),
            source: None,
        });
    };
    let fixtures = fixtures_for(discovery, conftests, &draft.shared_locations);
    let mut writer = entry_writer(&draft.combined, &draft.program, &fixtures);
    writer.shared.clone_from(&draft.shared);
    if place.is_some() {
        writer.hosted = draft.sessions.iter().map(|fixture| fixture.name.clone()).collect();
    }
    writer.batch = place;

    // ---- Generate the partition's entries and cross-module bindings ----
    let (cases, mut generated, members) = write_cases(&writer, discovery, &fixtures, &draft.rows)?;
    if !writer.shared.is_empty() {
        let roots: Vec<_> = draft.roots.iter().map(String::as_str).collect();
        generated.push_str(&write_group(&writer, &members, &roots)?);
    }
    if let Some(place) = &writer.batch {
        generated.push_str(&crate::test_batch::accessor_imports(
            source_path,
            &draft.sessions,
            place.frame,
        ));
        if place.position == 0 {
            generated.push_str(&crate::test_batch::batch_entry(place.files, place.frame));
        }
    }

    let mut checked = writer.blank_yield_fixtures(&draft.program.declarations);
    if !checked.ends_with('\n') {
        checked.push('\n');
    }
    checked.push_str(&writer.finish(&generated));
    Ok(NativeCases {
        cases,
        source: Some(checked),
    })
}

/// Borrow the retained fixture declarations in discovery order without rescanning the conftest chain.
fn fixtures_for<'a>(
    discovery: &'a DiscoveryResult,
    conftests: &'a [Arc<Conftest>],
    locations: &[(usize, usize)],
) -> Vec<&'a FixtureInfo> {
    locations
        .iter()
        .map(|&(layer, index)| &conftests[layer].discovery.fixtures[index])
        .chain(&discovery.fixtures)
        .collect()
}

/// Borrow the selected syntax and fixture declarations while inspecting or generating entries.
fn entry_writer<'a>(text: &'a str, program: &'a Program, fixtures: &[&'a FixtureInfo]) -> EntryWriter<'a> {
    let functions = program
        .declarations
        .iter()
        .filter_map(|declaration| match &declaration.node {
            Declaration::Function(function) => Some((function.name.clone(), function)),
            _ => None,
        })
        .collect();
    let fixtures = fixtures
        .iter()
        .map(|fixture| (fixture.name.clone(), *fixture))
        .collect();
    EntryWriter::new(text, fixtures, functions)
}

/// The plain session fixtures a file group reaches that its conftests declare, which modules below the same conftest
/// can share (`crate::test_batch`), in name order.
fn session_fixtures(writer: &EntryWriter<'_>, conftests: &[Arc<Conftest>]) -> Result<Vec<SessionFixture>, String> {
    let mut names: Vec<&String> = writer.shared.iter().collect();
    names.sort();
    let mut found = Vec::new();
    for name in names {
        let Some(fixture) = writer.fixtures.get(name.as_str()) else {
            continue;
        };
        if let Some(conftest) = shareable(fixture, conftests) {
            found.push(SessionFixture {
                conftest: conftest.path.clone(),
                name: name.clone(),
                ty: return_type_text(writer, name)?,
            });
        }
    }
    Ok(found)
}

/// Parse a test file's text with the session's vocabulary.
fn parse(session: &CompilationSession, path: &Path, text: &str) -> Result<incan_frontend::ast::Program, String> {
    session
        .parse_source(path, text, false)
        .map_err(|errors| format!("cannot parse test source {}: {errors:?}", path.display()))
}

/// An inline `module tests:` hoisted to its file's top level for the test unit, or `None` when the file's last
/// declaration is not its test module. The `module tests:` line is blanked and each later line loses the module's
/// indentation, so every line keeps its number and the module's fixtures, helpers and tests become top-level
/// declarations that generated entries, and the tests themselves, can call.
fn hoisted(program: &Program, text: &str) -> Option<String> {
    let Some(declaration) = program.declarations.last() else {
        return None;
    };
    let Declaration::TestModule(module) = &declaration.node else {
        return None;
    };
    let Some(first) = module.body.first() else {
        return None;
    };
    let body_start = text
        .get(..first.span.start)
        .and_then(|before| before.rfind('\n'))
        .map_or(0, |at| at + 1);
    let indent = text.get(body_start..first.span.start).unwrap_or("");
    let header = text.get(declaration.span.start..body_start).unwrap_or("");
    let mut lifted = text.get(..declaration.span.start).unwrap_or("").to_string();
    lifted.push_str(&crate::test_entries::blank(header, &[(0, header.len())]));
    for line in text.get(body_start..).unwrap_or("").split_inclusive('\n') {
        lifted.push_str(line.strip_prefix(indent).unwrap_or(line));
    }
    Some(lifted)
}

/// Write every test's entries, one per parameter row. In a file group (`crate::test_groups`) every case, a plain test
/// included, registers the group's entry and names its own function as the group member that runs it.
fn write_cases(
    writer: &EntryWriter<'_>,
    discovery: &DiscoveryResult,
    fixtures: &[&FixtureInfo],
    rows: &[Vec<Row>],
) -> Result<(Vec<NativeEntry>, String, Vec<Member>), String> {
    let grouped = !writer.shared.is_empty();
    let mut cases = Vec::new();
    let mut generated = String::new();
    let mut members = Vec::new();
    for (test, rows) in discovery.tests.iter().zip(rows) {
        let autouse = autouse_fixtures(fixtures, test);
        let function = writer.function(&test.function_name)?;
        let returns = return_type(writer, function);
        let mut roots: Vec<&str> = test.parameter_names.iter().map(String::as_str).collect();
        roots.extend(autouse.iter().copied());
        let asynchronous = writer.awaits(test, &roots);
        let yields = if grouped {
            shared_yields(writer, &roots)?
        } else {
            Vec::new()
        };
        if test.parameter_names.is_empty() && autouse.is_empty() {
            let mut case = plain_entry(test);
            if grouped {
                let marker = case_marker(writer, &case.entry);
                members.push(Member {
                    entry: case.entry.clone(),
                    marker: marker.clone(),
                    returns: returns.clone(),
                    asynchronous: test.is_async,
                    yields: yields.clone(),
                });
                case.entry = registered_group(writer);
                case.case = Some(marker);
            }
            cases.push(case);
            continue;
        }
        for row in rows {
            let entry = format!("{PREFIX}_{}", cases.len());
            generated.push_str(&write_entry(writer, &entry, test, function, row, &autouse)?);
            let (registered, case) = if grouped {
                let marker = case_marker(writer, &entry);
                members.push(Member {
                    entry: entry.clone(),
                    marker: marker.clone(),
                    returns: returns.clone(),
                    asynchronous,
                    yields: yields.clone(),
                });
                (registered_group(writer), Some(marker))
            } else {
                (entry, None)
            };
            cases.push(NativeEntry {
                entry: registered,
                case,
            });
        }
    }
    Ok((cases, generated, members))
}

/// Write one case's entry: a stage per `yield` fixture, outermost first, then the stage that calls the test. Stage
/// `k` receives the values of the `yield` fixtures before it and sets up its fixture's other parameters; its body is
/// the fixture's own statements, with the next stage called where the fixture yields.
fn write_entry(
    writer: &EntryWriter<'_>,
    entry: &str,
    test: &TestInfo,
    function: &FunctionDecl,
    row: &Row,
    autouse: &[&str],
) -> Result<String, String> {
    let returns = return_type(writer, function);
    let returns_value = returns != NONE_TYPE_NAME;
    let mut roots: Vec<&str> = test
        .parameter_names
        .iter()
        .filter(|name| !row.values.contains_key(name.as_str()))
        .map(String::as_str)
        .collect();
    roots.extend(autouse.iter().copied());
    let stages = writer.stages(&roots)?;
    let asynchronous = writer.awaits(test, &roots);
    let stage_name = |position: usize| {
        if position == 0 {
            entry.to_string()
        } else {
            format!("{entry}_stage_{position}")
        }
    };
    let stage_at = |position: usize, returns: String| Stage {
        name: stage_name(position),
        next: stage_name(position + 1),
        returns,
        returns_value,
        asynchronous,
        awaits_next: asynchronous,
    };
    let mut written = String::new();
    let mut staged: Vec<&str> = Vec::new();
    let mut bound: Vec<String> = Vec::new();
    for (position, fixture) in stages.iter().enumerate() {
        written.push_str(&writer.yield_stage(&stage_at(position, returns.clone()), fixture, &staged, &bound)?);
        staged.push(fixture.name.as_str());
        bound.push(format!(
            "{}: {}",
            fixture.name,
            return_type(writer, writer.function(&fixture.name)?)
        ));
    }
    let last = stage_at(stages.len(), returns);
    written.push_str(&writer.call_stage(&last, test, function, &row.values, autouse, &staged, &bound)?);
    Ok(written)
}

/// A function's written return type, `None` when it declares none.
fn return_type(writer: &EntryWriter<'_>, function: &FunctionDecl) -> String {
    let written = writer
        .text(function.return_type.span.start, function.return_type.span.end)
        .trim();
    if matches!(function.return_type.node, incan_frontend::ast::Type::Unit) || written.is_empty() {
        NONE_TYPE_NAME.to_string()
    } else {
        written.to_string()
    }
}

/// The marker a grouped case's group prints and the runner selects it by: its entry, or in a batch its entry led by
/// its module's position, since one process runs every module's cases.
fn case_marker(writer: &EntryWriter<'_>, entry: &str) -> String {
    match &writer.batch {
        Some(place) => place.marker(entry),
        None => entry.to_string(),
    }
}

/// The native entry a grouped case registers: its file group's, or in a batch the batch entry.
fn registered_group(writer: &EntryWriter<'_>) -> String {
    if writer.batch.is_some() {
        BATCH.to_string()
    } else {
        GROUP.to_string()
    }
}

/// A test that needs no entry registers under its own name.
fn plain_entry(test: &TestInfo) -> NativeEntry {
    NativeEntry {
        entry: test.function_name.clone(),
        case: None,
    }
}

/// Whether `path` is a standalone test file, whose tests and fixtures are top-level declarations.
fn is_named_test_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
    name.ends_with(".incn") && (name.starts_with("test_") || name.ends_with("_test.incn"))
}

/// The autouse fixtures a test does not already request: the shared ones, then the file's, in declaration order.
fn autouse_fixtures<'a>(fixtures: &[&'a FixtureInfo], test: &TestInfo) -> Vec<&'a str> {
    fixtures
        .iter()
        .copied()
        .filter(|fixture| fixture.autouse && !test.parameter_names.contains(&fixture.name))
        .map(|fixture| fixture.name.as_str())
        .collect()
}

/// The test's `@parametrize` decorators in source order, each as its argument names and its argument-value list.
fn parametrize_decorators<'a>(
    function: &'a FunctionDecl,
    aliases: &HashMap<String, Vec<String>>,
    semantics: &incan_frontend::testing_markers::TestingMarkerSemantics,
) -> Vec<(Vec<String>, Vec<&'a Spanned<Expr>>)> {
    let mut found = Vec::new();
    for decorator in &function.decorators {
        if resolve_testing_marker_kind(&decorator.node, aliases, semantics) != Some(TestingMarkerKind::Parametrize) {
            continue;
        }
        let names = match decorator.node.args.first() {
            Some(DecoratorArg::Positional(expr)) => match &expr.node {
                Expr::Literal(incan_frontend::ast::Literal::String(names)) => names
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        let values = match decorator.node.args.get(1) {
            Some(DecoratorArg::Positional(list)) => match &list.node {
                Expr::List(items) => items
                    .iter()
                    .filter_map(|item| match item {
                        ListEntry::Element(value) => Some(value),
                        ListEntry::Spread(_) => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        found.push((names, values));
    }
    found
}

/// Expand a test's `@parametrize` decorators into parameter rows: the cartesian product in decorator order, the first
/// decorator varying slowest, as 0.5.1 orders `test_stacked[1-a]`, `test_stacked[1-b]`, `test_stacked[2-a]`.
fn rows(
    test: &TestInfo,
    decorators: &[(Vec<String>, Vec<&Spanned<Expr>>)],
    text: &dyn Fn(&Spanned<Expr>) -> String,
) -> Result<Vec<Row>, String> {
    let collected: Vec<&Vec<ParametrizeCase>> = test
        .markers
        .iter()
        .filter_map(|marker| match marker {
            TestMarker::Parametrize(_, cases) => Some(cases),
            _ => None,
        })
        .collect();
    if collected.len() != decorators.len() {
        return Err(format!(
            "unsupported test contract for `{}`: a `@parametrize` decorator the native harness cannot read",
            test.function_name
        ));
    }
    let mut rows = vec![Row::default()];
    for ((names, values), cases) in decorators.iter().zip(collected) {
        if values.len() != cases.len() {
            return Err(format!(
                "unsupported test contract for `{}`: `@parametrize` values must be listed one by one",
                test.function_name
            ));
        }
        let mut expanded = Vec::new();
        for row in &rows {
            for (value, case) in values.iter().zip(cases) {
                let arguments = case_arguments(value);
                if arguments.len() != names.len() {
                    return Err(format!(
                        "parametrize case `{}` for test `{}` expected {} value(s), got {}",
                        case.display_id,
                        test.function_name,
                        names.len(),
                        arguments.len()
                    ));
                }
                let mut next = row.clone();
                next.ids.push(case.display_id.clone());
                for (name, argument) in names.iter().zip(arguments) {
                    next.values.insert(name.clone(), text(argument));
                }
                next.displays.extend(case.parameters.iter().cloned());
                next.markers.extend(case.markers.iter().cloned());
                expanded.push(next);
            }
        }
        rows = expanded;
    }
    Ok(rows)
}

/// The argument expressions of one parameter set: a tuple's elements, a single value, or `param_case`'s value.
fn case_arguments(value: &Spanned<Expr>) -> Vec<&Spanned<Expr>> {
    let case_value = match &value.node {
        Expr::Call(callee, _, args) if matches!(&callee.node, Expr::Ident(name) if name == "param_case") => {
            first_positional(args)
        }
        Expr::Constructor(name, args) if name == "param_case" => first_positional(args),
        _ => None,
    };
    let value = case_value.unwrap_or(value);
    match &value.node {
        Expr::Tuple(elements) => elements.iter().collect(),
        _ => vec![value],
    }
}

/// The first positional argument of a call.
fn first_positional(args: &[CallArg]) -> Option<&Spanned<Expr>> {
    args.iter().find_map(|arg| match arg {
        CallArg::Positional(value) => Some(value),
        _ => None,
    })
}
