//! Keep the compiler's test census in the worker reserved by one test request.
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use incan_driver::session::CompilationSession;
use incan_driver::unit::{UnitDescription, UnitKind};

use crate::test_conftest::{fixture_directories, fixture_source};
use crate::test_unit::{CollectedTest, DraftCollector, ModuleDraft, TestDraft, TestLayout};

/// The request-local lease sent only with compilations authorized to consume the draft.
pub(crate) const LEASE_INPUT: &str = "INCAN_INTERNAL_TEST_CENSUS";

thread_local! {
    static CENSUS: RefCell<Option<Census>> = const { RefCell::new(None) };
}

struct Census {
    lease: PathBuf,
    project: PathBuf,
    standalone: bool,
    features: BTreeSet<String>,
    modules: HashMap<PathBuf, ModuleDraft>,
    observations: HashMap<PathBuf, Option<SourceStamp>>,
    staged: Option<(Vec<PathBuf>, TestLayout)>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum ModuleReport<'a> {
    Cases(&'a [CollectedTest]),
    Refused { error: &'a str },
}

impl Census {
    /// Read one complete descriptor, observe the selected inputs and publish the draft's case census.
    fn open(lease: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let unit = UnitDescription::read(lease).map_err(|why| why.message)?;
        if unit.kind != UnitKind::Test {
            return Err("test census requires a test descriptor".into());
        }
        let session = CompilationSession::for_formatting(&unit).map_err(|why| why.message)?;
        let mut observations = HashMap::new();
        let mut collector = DraftCollector::new(&session);
        let mut modules = Vec::new();
        for file in std::iter::once(&unit.source).chain(&unit.test_batch) {
            let surveyed = observe_module(file, &mut observations).and_then(|()| collector.read(file));
            modules.push((file, surveyed));
        }
        let reports: Vec<_> = modules
            .iter()
            .map(|(_, module)| match module {
                Ok(module) => ModuleReport::Cases(module.cases()),
                Err(error) => ModuleReport::Refused { error },
            })
            .collect();
        serde_json::to_writer(std::io::stdout().lock(), &reports)?;
        Ok(Self {
            lease: lease.to_path_buf(),
            project: unit.project_root,
            standalone: unit.standalone_script,
            features: unit.active_features,
            modules: modules
                .into_iter()
                .filter_map(|(file, module)| module.ok().map(|module| (file.clone(), module)))
                .collect(),
            observations,
            staged: None,
        })
    }

    /// Reject a changing census before it can feed a native publication or launch a test.
    fn verify(&self, path: &Path, observed: &Option<SourceStamp>) -> Result<(), String> {
        if &SourceStamp::read(path)? != observed {
            return Err(format!("test inputs changed after census: {}", path.display()));
        }
        Ok(())
    }

    /// Consume exactly the inputs named by this held miss, in its descriptor's placement order.
    fn take(&mut self, unit: &UnitDescription) -> Result<TestDraft, String> {
        if unit.kind != UnitKind::Test
            || (!self.standalone || !unit.standalone_script) && self.project != unit.project_root
            || self.features != unit.active_features
        {
            return Err("the executable descriptor belongs to another test census".into());
        }
        let mut modules = Vec::new();
        let mut verified = HashSet::new();
        for file in std::iter::once(&unit.source).chain(&unit.test_batch) {
            for input in test_inputs(file)? {
                if verified.insert(input.clone()) {
                    let stamp = self
                        .observations
                        .get(&input)
                        .ok_or("test input was absent from the census")?;
                    self.verify(&input, stamp)?;
                }
            }
            modules.push(
                self.modules
                    .remove(file)
                    .ok_or("test module is unavailable in its census")?,
            );
        }
        Ok(TestDraft { modules })
    }
}

/// Settle the compiler-owned census for this reserved worker. Listing never retains a draft.
pub(crate) fn request(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    match arguments {
        [operation, path] if operation == "census" || operation == "list" => {
            let path = PathBuf::from(path);
            let draft = incan_frontend::compiler_stack::run_on_compiler_stack(move || {
                Census::open(&path).map_err(|error| error.to_string())
            })?;
            if operation == "list" {
                for (path, stamp) in &draft.observations {
                    draft.verify(path, stamp)?;
                }
            } else {
                CENSUS.with_borrow_mut(|current| *current = Some(draft));
            }
        }
        [operation, path] if operation == "demand" => crate::rust_record_export::demand(std::slice::from_ref(path))?,
        [operation] if operation == "finish" => {
            if let Some(draft) = CENSUS.with_borrow_mut(Option::take) {
                for (path, stamp) in &draft.observations {
                    draft.verify(path, stamp)?;
                }
            }
        }
        _ => return Err("expected test census, list or finish".into()),
    }
    Ok(())
}

/// Lend the staged overlay to Rust demand and retain it for the subsequent compile of this claimed partition.
pub(crate) fn with_demand<T>(
    unit: &UnitDescription,
    demand: impl FnOnce(Option<&TestLayout>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(lease) = incan_driver::invocation_inputs::setting(LEASE_INPUT) else {
        return demand(None);
    };
    CENSUS.with_borrow_mut(|current| {
        let Some(census) = current.as_mut().filter(|draft| draft.lease == Path::new(&lease)) else {
            return demand(None);
        };
        let layout = render(census.take(unit)?, &unit.project_root)?;
        let result = demand(Some(&layout))?;
        census.staged = Some((partition_files(unit), layout));
        Ok(result)
    })
}

/// Take the test layout rendered for Rust demand, or stage it now when no demand was required.
pub(crate) fn stage(unit: &UnitDescription) -> Result<Option<TestLayout>, String> {
    let Some(lease) = incan_driver::invocation_inputs::setting(LEASE_INPUT) else {
        return Ok(None);
    };
    CENSUS.with_borrow_mut(|current| {
        let Some(census) = current.as_mut().filter(|draft| draft.lease == Path::new(&lease)) else {
            return Ok(None);
        };
        if let Some((files, layout)) = census.staged.take() {
            if files == partition_files(unit) {
                return Ok(Some(layout));
            }
        }
        render(census.take(unit)?, &unit.project_root).map(Some)
    })
}

/// Retain only the placement identity needed to recover an already staged layout.
fn partition_files(unit: &UnitDescription) -> Vec<PathBuf> {
    std::iter::once(&unit.source).chain(&unit.test_batch).cloned().collect()
}

/// Generate the claimed test layout on the compiler's normal stack.
fn render(draft: TestDraft, project: &Path) -> Result<TestLayout, String> {
    let project = project.to_path_buf();
    incan_frontend::compiler_stack::run_on_compiler_stack(move || draft.stage(&project).map(TestLayout::from))
}

/// Release the retained draft when the command that owned its descriptor has gone away.
pub(crate) fn release_abandoned() {
    CENSUS.with_borrow_mut(|current| {
        if current.as_ref().is_some_and(|draft| !draft.lease.is_file()) {
            *current = None;
        }
    });
}

/// Record the initial presence and filesystem identity of each distinct authored input.
fn observe_module(file: &Path, observed: &mut HashMap<PathBuf, Option<SourceStamp>>) -> Result<(), String> {
    for path in test_inputs(file)? {
        if let std::collections::hash_map::Entry::Vacant(slot) = observed.entry(path) {
            let stamp = SourceStamp::read(slot.key())?;
            slot.insert(stamp);
        }
    }
    Ok(())
}

/// Observe the test and the conftest candidates whose presence affects its fixture chain.
fn test_inputs(file: &Path) -> Result<Vec<PathBuf>, String> {
    let physical = file
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", file.display()))?;
    let mut inputs = vec![file.to_path_buf()];
    inputs.extend(fixture_directories(&physical).map(fixture_source));
    Ok(inputs)
}

#[derive(PartialEq, Eq)]
struct SourceStamp {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl SourceStamp {
    /// Read only filesystem identity and change metadata, including replace-in-place detection on Unix.
    fn read(path: &Path) -> Result<Option<Self>, String> {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot observe {}: {error}", path.display())),
        };
        Self::from_metadata(metadata)
            .map(Some)
            .map_err(|error| format!("cannot observe {}: {error}", path.display()))
    }

    /// Record the change fields of this exact metadata observation.
    fn from_metadata(metadata: Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}
