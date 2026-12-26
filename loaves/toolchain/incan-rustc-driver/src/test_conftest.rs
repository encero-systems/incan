//! Fixtures a test file receives from `conftest.incn` files, as 0.5.1 shares them.
//!
//! Every `conftest.incn` from the test file's directory up to the `tests` directory above it contributes its fixtures;
//! a nearer conftest's fixture takes precedence over a farther one's, and a fixture the test file declares itself over
//! both. As 0.5.1 compiled a test file together with its conftests, the checked test file carries each conftest's text
//! after its own, with every shadowed fixture blanked and every import the file or a nearer conftest already makes
//! blanked too, so plain, `yield` and async shared fixtures are ordinary declarations beside the tests.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::session::CompilationSession;
use incan_driver::testing::discovery::{CollectionEvalContext, discover_tests_in_program};
use incan_driver::testing::types::{DiscoveryResult, FixtureInfo};
use incan_frontend::ast::{Declaration, Program};
use incan_frontend::decorator_resolution::collect_declaration_import_aliases;

/// The directories that can supply conftests, starting at the test file and ending at its nearest tests root.
pub(crate) fn fixture_directories(test_file: &Path) -> impl Iterator<Item = &Path> {
    let parents = test_file.ancestors().skip(1);
    let root = parents
        .clone()
        .find(|directory| directory.file_name().is_some_and(|name| name == "tests"));
    parents.take_while(move |directory| root.is_some_and(|tests| directory.starts_with(tests)))
}

/// The fixture source slot whose presence controls discovery in this directory.
pub(crate) fn fixture_source(directory: &Path) -> PathBuf {
    directory.join("conftest.incn")
}

/// The one spelling of a test module or conftest: resolved, and without the verbatim prefix that a resolved Windows
/// path carries. Checking looks for a module's generated source under it, and the project root is spelled so too.
pub(crate) fn resolved_source(file: &Path) -> Result<PathBuf, String> {
    incan_loaf_names::physical(file).map_err(|error| format!("cannot resolve {}: {error}", file.display()))
}

/// One `conftest.incn` a test file receives fixtures from, and the fixtures it declares.
pub(crate) struct Conftest {
    pub(crate) path: PathBuf,
    pub(crate) discovery: DiscoveryResult,
    pub(crate) authored: Arc<ConftestSource>,
}

/// One parsed observation shared by every conftest alias and test file in this unit.
pub(crate) struct ConftestSource {
    pub(crate) text: String,
    pub(crate) program: Program,
}

/// Memoize source observations and directory-local fixture discovery for one test unit.
#[derive(Default)]
pub(crate) struct ConftestCensus {
    directories: HashMap<PathBuf, Option<Arc<Conftest>>>,
    sources: HashMap<PathBuf, Arc<ConftestSource>>,
}

impl ConftestCensus {
    /// The conftests of `test_file`, nearest first: its own directory's, then each parent's up to the nearest `tests`
    /// directory above it. Each is collected seeing its parents' fixtures, which it may depend on.
    pub(crate) fn chain(
        &mut self,
        test_file: &Path,
        context: &CollectionEvalContext,
        session: &CompilationSession,
    ) -> Result<Vec<Arc<Conftest>>, String> {
        let directories: Vec<&Path> = fixture_directories(test_file).collect();
        let mut chain = Vec::new();
        for directory in directories.iter().rev() {
            if !self.directories.contains_key(*directory) {
                let discovered = self.discover(directory, &chain, context, session)?;
                self.directories.insert(directory.to_path_buf(), discovered);
            }
            if let Some(Some(conftest)) = self.directories.get(*directory) {
                chain.push(Arc::clone(conftest));
            }
        }
        chain.reverse();
        Ok(chain)
    }

    /// Discover a directory's fixtures against its real inherited chain, borrowing the canonical syntax observation.
    fn discover(
        &mut self,
        directory: &Path,
        inherited: &[Arc<Conftest>],
        context: &CollectionEvalContext,
        session: &CompilationSession,
    ) -> Result<Option<Arc<Conftest>>, String> {
        let path = fixture_source(directory);
        if !path.is_file() {
            return Ok(None);
        }
        let path = resolved_source(&path)?;
        let authored = match self.sources.get(&path) {
            Some(source) => Arc::clone(source),
            None => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
                let program = session
                    .parse_source(&path, &text, false)
                    .map_err(|errors| format!("cannot parse {}: {errors:?}", path.display()))?;
                let source = Arc::new(ConftestSource { text, program });
                self.sources.insert(path.clone(), Arc::clone(&source));
                source
            }
        };
        let visible = Conftest::names(inherited);
        let discovery = discover_tests_in_program(&path, &authored.program, &visible, &[], &[], context, session)
            .map_err(|error| error.to_string())?;
        Ok(Some(Arc::new(Conftest {
            path,
            discovery,
            authored,
        })))
    }
}

impl Conftest {
    /// Every fixture name a chain offers a test file.
    pub(crate) fn names(chain: &[Arc<Self>]) -> Vec<String> {
        chain
            .iter()
            .flat_map(|conftest| conftest.discovery.fixtures.iter().map(|fixture| fixture.name.clone()))
            .collect()
    }
}

/// A chain's text to append to a test file, and indexes of the shared fixtures it keeps, nearest conftest first.
/// The indexes let the draft retain the original conftests without copying their fixture metadata.
///
/// 1. A fixture the test file or a nearer conftest declares shadows a farther one's: the farther one is blanked.
/// 2. An import whose every name is already imported, by the test file or a nearer conftest, and a conftest's module
///    docstring are blanked.
/// 3. Every other line is kept, so a shared fixture still sees its own conftest's imports and helpers.
pub(crate) fn appended(
    chain: &[Arc<Conftest>],
    own_fixtures: &[FixtureInfo],
    own_imports: HashSet<String>,
) -> (String, Vec<(usize, usize)>) {
    let mut declared: HashSet<String> = own_fixtures.iter().map(|fixture| fixture.name.clone()).collect();
    let mut imported = own_imports;
    let mut text = String::new();
    let mut kept = Vec::new();
    for (layer, conftest) in chain.iter().enumerate() {
        let source = &conftest.authored.text;
        let program = &conftest.authored.program;
        let mut regions = Vec::new();
        for declaration in &program.declarations {
            match &declaration.node {
                // 1. A shadowed fixture.
                Declaration::Function(function)
                    if declared.contains(&function.name)
                        && conftest
                            .discovery
                            .fixtures
                            .iter()
                            .any(|fixture| fixture.name == function.name) =>
                {
                    regions.push(crate::test_entries::declaration_region(source, declaration, function));
                }
                // A conftest's module docstring belongs at the top of its own file only.
                Declaration::Docstring(_) => regions.push((declaration.span.start, declaration.span.end)),
                // 2. An import the checked file already makes.
                Declaration::Import(_) => {
                    let names = collect_declaration_import_aliases(std::slice::from_ref(declaration));
                    if !names.is_empty() && names.keys().all(|name| imported.contains(name)) {
                        regions.push((declaration.span.start, declaration.span.end));
                    }
                    imported.extend(names.into_keys());
                }
                _ => {}
            }
        }
        for (index, fixture) in conftest.discovery.fixtures.iter().enumerate() {
            if declared.insert(fixture.name.clone()) {
                kept.push((layer, index));
            }
        }
        // 3. The rest of the conftest, after the file and any nearer conftest.
        text.push_str("\n\n");
        text.push_str(&crate::test_entries::blank(source, &regions));
    }
    (text, kept)
}

#[cfg(test)]
mod tests {
    use super::{Arc, CollectionEvalContext, CompilationSession, ConftestCensus};
    use crate::test_unit::TestDraft;
    use incan_driver::unit::UnitDescription;
    use std::fs;

    /// One draft keeps its test and conftest observations while later reads see their edits.
    #[test]
    fn test_conftest_census_pins_one_observation_per_unit() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let tests = project.path().join("tests");
        fs::create_dir(&tests)?;
        let file = tests.join("conftest.incn");
        fs::write(&file, "def helper() -> int:\n    return 7\n")?;
        let first = tests.join("test_first.incn");
        let second = tests.join("test_second.incn");
        fs::write(&first, "def test_first() -> None:\n    pass\n")?;
        let record = internal_models_native::UnitRecord {
            kind: "program".into(),
            source: first.to_string_lossy().into_owned(),
            project_root: project.path().to_string_lossy().into_owned(),
            source_root: tests.to_string_lossy().into_owned(),
            package: "fixture_census".into(),
            version: "0.1.0".into(),
            profile: "debug".into(),
            ..Default::default()
        };
        let unit = UnitDescription::from_record(record, &project.path().join("main.unit"))?;
        let session = CompilationSession::for_formatting(&unit)?;
        let context = CollectionEvalContext::default();
        let mut census = ConftestCensus::default();
        let original = census.chain(&first, &context, &session)?;
        let draft = TestDraft::parse([&first], &session)?;
        fs::write(&file, "def helper(")?;
        fs::write(&first, "def test_first(")?;
        let retained = census.chain(&second, &context, &session)?;
        let ([original], [retained]) = (original.as_slice(), retained.as_slice()) else {
            return Err("the test files must share one conftest".into());
        };
        assert!(Arc::ptr_eq(original, retained));
        assert!(ConftestCensus::default().chain(&second, &context, &session).is_err());
        let staged = draft.stage(project.path())?;
        let [test] = staged.tests.as_slice() else {
            return Err("the staged draft must retain the original test".into());
        };
        assert_eq!(test.name, "test_first");
        Ok(())
    }
}

#[cfg(test)]
mod spelling_tests {
    use super::{fixture_directories, fixture_source, resolved_source};
    use std::fs;

    /// A module, its conftest and the project root share one spelling, whatever spelling asks for them, so a generated
    /// source is found under the entry's path and reports name the module below its project.
    #[test]
    fn a_test_source_is_spelled_as_its_project_is() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let tests = project.path().join("tests");
        fs::create_dir(&tests)?;
        for name in ["test_a.incn", "conftest.incn"] {
            fs::write(tests.join(name), "")?;
        }
        let root = incan_loaf_names::physical(project.path())?;
        let module = resolved_source(&tests.join("../tests/test_a.incn"))?;
        assert_eq!(module, root.join("tests").join("test_a.incn"));
        assert_eq!(resolved_source(&tests.canonicalize()?.join("test_a.incn"))?, module);
        assert_eq!(
            crate::test_batch::reported_name(&module, project.path()),
            "tests/test_a.incn"
        );
        let beside = crate::test_batch::reported_name(&module, &tests.join("absent"));
        assert_eq!(beside, incan_loaf_names::portable(&module));
        #[cfg(windows)]
        assert!(!beside.contains('\\'));
        for conftest in fixture_directories(&module).map(fixture_source) {
            assert_eq!(resolved_source(&conftest)?, conftest);
        }
        assert!(resolved_source(&tests.join("absent.incn")).is_err_and(|why| why.contains("absent.incn")));
        Ok(())
    }
}
