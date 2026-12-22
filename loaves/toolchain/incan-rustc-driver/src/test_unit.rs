//! Session test collection and the outcome policy passed to Oven beside a native test executable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::test_batch::{BatchPlace, SessionFixture};
use crate::test_conftest::{Conftest, ConftestCensus};
use incan_driver::session::CompilationSession;
use incan_driver::testing::discovery::{CollectionEvalContext, discover_tests_in_program};
use incan_driver::testing::types::{DiscoveryResult, TestMarker};
use incan_driver::unit::{UnitDescription, UnitKind};
use rustc_ast as ast;
use rustc_span::Span;

/// One collected test case's report name, native entry, parameters, outcome markers and selection markers, resolved
/// once by the session collector.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CollectedTest {
    pub(crate) name: String,
    // The zero-argument function the native harness registers: the test itself, or its generated case entry.
    #[serde(rename = "native")]
    pub(crate) entry: String,
    // In a file group, the function the group runs for this case; the runner selects cases by it.
    case: Option<String>,
    // A parametrized case's display values, which machine-readable reports carry.
    parameters: Vec<String>,
    skip: Option<String>,
    xfail: Option<String>,
    // `@slow`, which the runner leaves out unless asked, and the `@mark` names its marker expressions select.
    slow: bool,
    marks: Vec<String>,
    // Marks the test module does not register in `TEST_MARKERS`, which strict marker selection refuses.
    unregistered: Vec<String>,
    // `@timeout`, the test's own time limit in milliseconds, which the runner applies in place of its default.
    timeout_ms: Option<u64>,
    // `@resource` names the runner never holds by two running tests at once, and `@serial`, which runs alone.
    resources: Vec<String>,
    serial: bool,
    // In a batch unit, the test module the case belongs to.
    file: Option<PathBuf>,
    // The plain session fixtures the case's module shares with other modules below their conftest
    // (`crate::test_batch`), which the runner batches modules by.
    sessions: Vec<String>,
}

/// A test unit's collected cases, and each module checked with generated text: the entry module when any case needs
/// a generated entry, and in a batch every module and each conftest that hosts a shared fixture.
pub(crate) struct CollectedUnit {
    pub(crate) tests: Vec<CollectedTest>,
    pub(crate) sources: Vec<(PathBuf, String)>,
}

/// Generated source and case registrations for the checking activation that consumes a retained draft.
pub(crate) struct TestLayout {
    pub(crate) tests: Vec<CollectedTest>,
    pub(crate) sources: HashMap<PathBuf, String>,
}

impl From<CollectedUnit> for TestLayout {
    /// Move generated source into the overlay index that every checking attempt borrows.
    fn from(collected: CollectedUnit) -> Self {
        Self {
            tests: collected.tests,
            sources: collected.sources.into_iter().collect(),
        }
    }
}

/// Collect and stage a test unit that already names its partition. Non-test units have no harness products.
pub(crate) fn collect(unit: &UnitDescription, session: &CompilationSession) -> Result<CollectedUnit, String> {
    if unit.kind != UnitKind::Test {
        return Ok(CollectedUnit {
            tests: Vec::new(),
            sources: Vec::new(),
        });
    }
    let files = std::iter::once(&unit.source).chain(&unit.test_batch);
    TestDraft::parse(files, session)?.stage(&session.unit().project_root)
}

/// The source observations owned by one collection round, in selection order.
pub(crate) struct TestDraft {
    pub(crate) modules: Vec<ModuleDraft>,
}

impl TestDraft {
    /// Parse each selected file and each shared conftest once before the runner chooses a layout.
    pub(crate) fn parse<'a>(
        files: impl IntoIterator<Item = &'a PathBuf>,
        session: &CompilationSession,
    ) -> Result<Self, String> {
        let mut collector = DraftCollector::new(session);
        let modules = files
            .into_iter()
            .map(|file| collector.read(file))
            .collect::<Result<_, _>>()?;
        Ok(Self { modules })
    }

    /// Stage a chosen partition, borrowing the conftest observations while emitting the hosting modules.
    pub(crate) fn stage(mut self, project_root: &Path) -> Result<CollectedUnit, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation",
            "incan_rustc_driver::stage_test_partition",
            members = self.modules.len(),
            input = ?self.modules.first().map(|module| &module.file)
        )
        .entered();
        let files: Vec<_> = self.modules.iter().map(|module| module.file.clone()).collect();
        let batched = files.len() > 1;
        let case_rows: Vec<_> = self
            .modules
            .iter_mut()
            .map(|module| std::mem::take(&mut module.tests))
            .collect();
        let mut indexed = HashMap::new();
        if batched {
            for conftest in self.modules.iter().flat_map(|module| &module.conftests) {
                indexed
                    .entry(conftest.path.as_path())
                    .or_insert_with(|| conftest.as_ref());
            }
        }
        let frame = batched.then(|| crate::test_batch::frame(&files, indexed.keys().copied()));
        let mut unit = CollectedUnit {
            tests: Vec::new(),
            sources: Vec::new(),
        };
        let mut hosted = HashMap::<&SessionFixture, usize>::new();
        for (position, (module, rows)) in self.modules.iter().zip(case_rows).enumerate() {
            let place = frame.as_deref().map(|frame| BatchPlace {
                position,
                files: &files,
                frame,
            });
            let (tests, source) = stage_module(module, rows, place, project_root)?;
            if batched && source.is_none() {
                return Err(format!("test batch module {} has no file group", module.file.display()));
            }
            unit.tests.extend(tests);
            unit.sources.extend(source.map(|text| (module.file.clone(), text)));
            for fixture in module.sessions() {
                let position = hosted.len();
                hosted.entry(fixture).or_insert(position);
            }
        }
        if batched {
            let mut ordered: Vec<_> = hosted.into_iter().collect();
            ordered.sort_unstable_by_key(|(_, position)| *position);
            let hosted: Vec<_> = ordered.into_iter().map(|(fixture, _)| fixture.clone()).collect();
            unit.sources
                .extend(crate::test_batch::conftest_sources(&hosted, &indexed)?);
        }
        Ok(unit)
    }
}

/// Parse each module in one context and share the conftest observations between its source reads.
pub(crate) struct DraftCollector<'a> {
    session: &'a CompilationSession,
    context: CollectionEvalContext,
    conftests: ConftestCensus,
}

impl<'a> DraftCollector<'a> {
    /// Share the session's testing vocabulary, active features and fixture cache across the census.
    pub(crate) fn new(session: &'a CompilationSession) -> Self {
        Self {
            session,
            context: CollectionEvalContext::new(session.unit().active_features.clone()),
            conftests: ConftestCensus::default(),
        }
    }

    /// Return one retained module or its source diagnostic, without generating a partition.
    pub(crate) fn read(&mut self, file: &Path) -> Result<ModuleDraft, String> {
        let path = file
            .canonicalize()
            .map_err(|error| format!("cannot resolve test module {}: {error}", file.display()))?;
        let conftests = self.conftests.chain(&path, &self.context, self.session)?;
        ModuleDraft::parse(path, conftests, &self.context, self.session)
    }
}

/// One module's authored discovery and layout-independent entry plan.
pub(crate) struct ModuleDraft {
    pub(crate) file: PathBuf,
    conftests: Vec<Arc<Conftest>>,
    discovery: DiscoveryResult,
    entries: Option<crate::test_cases::EntryDraft>,
    tests: Vec<CollectedTest>,
}

impl ModuleDraft {
    /// Discover against the same authored syntax used to prepare native entry generation.
    fn parse(
        file: PathBuf,
        conftests: Vec<Arc<Conftest>>,
        context: &CollectionEvalContext,
        session: &CompilationSession,
    ) -> Result<Self, String> {
        let shared = Conftest::names(&conftests);
        let source = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read test source {}: {error}", file.display()))?;
        let program = session
            .parse_source(&file, &source, false)
            .map_err(|errors| format!("cannot parse test source {}: {errors:?}", file.display()))?;
        let discovery = discover_tests_in_program(&file, &program, &shared, &[], &[], context, session)?;
        let entries = crate::test_cases::draft(&file, session, &discovery, &conftests, source, program)?;
        let sessions = entries.as_ref().map_or_else(Vec::new, |draft| {
            draft
                .sessions
                .iter()
                .map(|fixture| fixture.key(&session.unit().project_root))
                .collect()
        });
        let tests = crate::test_cases::census(&discovery, entries.as_ref())
            .map(|case| collected_case(case, &discovery.known_markers, &sessions))
            .collect();
        Ok(Self {
            file,
            conftests,
            discovery,
            entries,
            tests,
        })
    }

    /// Lend the census metadata that is independent of native placement.
    pub(crate) fn cases(&self) -> &[CollectedTest] {
        &self.tests
    }

    /// The conftest session fixtures that can join this module to another module.
    fn sessions(&self) -> &[SessionFixture] {
        self.entries.as_ref().map_or(&[], |entries| &entries.sessions)
    }
}

/// Stage one module and bind its existing case rows to the layout-specific native names.
fn stage_module(
    module: &ModuleDraft,
    mut tests: Vec<CollectedTest>,
    place: Option<BatchPlace<'_>>,
    project_root: &Path,
) -> Result<(Vec<CollectedTest>, Option<String>), String> {
    let file = place
        .is_some()
        .then(|| crate::test_batch::project_path(&module.file, project_root));
    let planned = crate::test_cases::stage(
        &module.file,
        &module.discovery,
        &module.conftests,
        module.entries.as_ref(),
        place,
    )?;
    if tests.len() != planned.cases.len() {
        return Err("test placement changed the case census".into());
    }
    for (test, case) in tests.iter_mut().zip(planned.cases) {
        test.entry = case.entry;
        test.case = case.case;
        test.file = file.map(Path::to_path_buf);
    }
    Ok((tests, planned.source))
}

/// Apply test and parameter markers once, before a native entry or a file group exists.
fn collected_case(case: crate::test_cases::CaseRow<'_>, known: &[String], sessions: &[String]) -> CollectedTest {
    let mut entry = CollectedTest {
        name: case.name,
        entry: String::new(),
        case: None,
        parameters: case.parameters.to_vec(),
        skip: None,
        xfail: None,
        slow: false,
        marks: Vec::new(),
        unregistered: Vec::new(),
        timeout_ms: case
            .test
            .timeout
            .map(|limit| u64::try_from(limit.as_millis()).unwrap_or(u64::MAX)),
        resources: Vec::new(),
        serial: false,
        file: None,
        sessions: sessions.to_vec(),
    };
    for marker in case.test.markers.iter().chain(case.markers) {
        apply_marker(&mut entry, marker.clone(), known);
    }
    entry
}

/// Record one marker on a collected case; a `param_case` marker applies to its case alone.
fn apply_marker(entry: &mut CollectedTest, marker: TestMarker, known_markers: &[String]) {
    match marker {
        TestMarker::Skip(reason) => entry.skip = Some(reason),
        TestMarker::XFail(reason) => entry.xfail = Some(reason),
        TestMarker::Slow => entry.slow = true,
        TestMarker::Mark(name) => {
            if !known_markers.contains(&name) && !entry.unregistered.contains(&name) {
                entry.unregistered.push(name.clone());
            }
            if !entry.marks.contains(&name) {
                entry.marks.push(name);
            }
        }
        TestMarker::Resource(name) => {
            if !entry.resources.contains(&name) {
                entry.resources.push(name);
            }
        }
        TestMarker::Serial => entry.serial = true,
        TestMarker::Timeout(limit) => {
            entry.timeout_ms = Some(u64::try_from(limit.as_millis()).unwrap_or(u64::MAX));
        }
        TestMarker::Test | TestMarker::Parametrize(..) => {}
    }
}

/// Pair checked native entries with collected policies without deriving discovery from emitted names.
pub(crate) fn report(tests: &[CollectedTest], native: &[String]) -> Result<serde_json::Value, String> {
    if tests.len() != native.len() {
        return Err("test lowering lost a collected entry".into());
    }
    Ok(serde_json::Value::Array(
        tests
            .iter()
            .zip(native)
            .map(|(test, native)| {
                serde_json::json!({
                    "name": test.name,
                    "native": native,
                    "case": test.case,
                    "parameters": test.parameters,
                    "skip": test.skip,
                    "xfail": test.xfail,
                    "slow": test.slow,
                    "marks": test.marks,
                    "unregistered": test.unregistered,
                    "timeout_ms": test.timeout_ms,
                    "resources": test.resources,
                    "serial": test.serial,
                    "file": test.file.as_ref().map(|file| file.display().to_string()),
                    "sessions": test.sessions,
                })
            })
            .collect(),
    ))
}

/// Register a checked function with rustc's native harness without parsing generated Rust source.
pub(crate) fn attribute(generator: &ast::attr::AttrIdGenerator, span: Span) -> ast::Attribute {
    ast::attr::mk_attr_from_item(
        generator,
        ast::AttrItem {
            unsafety: ast::Safety::Default,
            path: ast::Path::from_ident(crate::ast_build::ident("test", span)),
            args: ast::AttrItemKind::Unparsed(ast::AttrArgs::Empty),
            tokens: None,
        },
        None,
        ast::AttrStyle::Outer,
        span,
    )
}
