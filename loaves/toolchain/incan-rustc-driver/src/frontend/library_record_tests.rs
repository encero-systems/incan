//! A library compiled with the records of its previous compile does again only what an edit changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use incan_mir_plan_native::{LoweringEvent, decode_lowering_event};
use internal_models::GraphBodyValue;
use internal_models_native::compiled_body_rows::{CompiledBodyOutput, decode_compiled_body_row};
use sha2::{Digest, Sha256};

use super::compile_unit;
use super::provider_count_tests::{authored_source_request, describe_provider, test_sysroot};

type Failure = Box<dyn std::error::Error>;

const NAME: &str = "recorded_library";

/// One library in its scratch project, compiled as Oven compiles a project's shared library.
struct Library {
    scratch: tempfile::TempDir,
    unit: PathBuf,
    sysroot: String,
}

/// What one compile did: how many bodies it checked, and the lowered functions by whether their product was reused.
#[derive(Debug)]
struct Work {
    checked: usize,
    lowered: BTreeSet<String>,
    reused: BTreeSet<String>,
}

impl Library {
    /// Two modules beside a library root that calls both.
    fn create() -> Result<Self, Failure> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        fs::write(
            root.join("steady.incn"),
            "pub def steady(value: int) -> int:\n    return value + 2\n",
        )?;
        fs::write(root.join("edited.incn"), edited_source(3))?;
        let source = "from edited import edited\nfrom steady import steady\n\n\npub def total(value: int) -> int:\n    return steady(value) + edited(value)\n";
        let unit = describe_provider(root, NAME, source)?;
        Ok(Self {
            unit,
            sysroot: test_sysroot()?,
            scratch,
        })
    }

    /// A directory of one compile, which a later compile reads.
    fn directory(&self, name: &str) -> PathBuf {
        self.scratch.path().join(name)
    }

    /// Compile with `options` and return the count of the bodies this compile checked.
    fn compile(&self, name: &str, options: &[(&str, &Path)]) -> Result<usize, Failure> {
        let counts = self.directory(name).join("checked-body-counts.crumb");
        let output = self.directory(name).join(format!("lib{NAME}.rlib"));
        fs::create_dir_all(self.directory(name))?;
        let mut arguments = vec![
            self.unit.to_string_lossy().into_owned(),
            NAME.to_owned(),
            output.to_string_lossy().into_owned(),
            self.sysroot.clone(),
            "--no-codegraph".to_owned(),
            "--checked-body-counts".to_owned(),
            counts.to_string_lossy().into_owned(),
            "--rustc-arg".to_owned(),
            format!("-Cmetadata=incan-unit-{name}"),
            "--native-library-reuse-request".to_owned(),
            authored_source_request(self.scratch.path(), &["edited.incn", "lib.incn", "steady.incn"])?,
        ];
        for (option, path) in options {
            arguments.extend([(*option).to_owned(), path.to_string_lossy().into_owned()]);
        }
        compile_unit(&arguments, false, None)?;
        assert!(output.is_file(), "the library did not finish");
        let checked = internal_models::decode_provider_body_tally(&fs::read(&counts)?, &arguments[0], &arguments[6])?;
        Ok(usize::try_from(checked)?)
    }

    /// Compile with the records in `inputs`, publishing this compile's records under `name`.
    fn compile_recorded(&self, name: &str, inputs: &Path) -> Result<Work, Failure> {
        let report = self.report(name);
        fs::create_dir_all(&report)?;
        let checked = self.compile(
            name,
            &[
                ("--graph-body-records", inputs),
                ("--plan-record-products", inputs),
                ("--plan-record-report", &report),
                ("--graph-body-output", &self.graph_output(name)),
            ],
        )?;
        let (mut lowered, mut reused) = (BTreeSet::new(), BTreeSet::new());
        for event in self.events(name)? {
            if event.reused { &mut reused } else { &mut lowered }.insert(event.function);
        }
        Ok(Work {
            checked,
            lowered,
            reused,
        })
    }

    /// The directory a compile reports its lowered functions to.
    fn report(&self, name: &str) -> PathBuf {
        self.directory("reports").join(name)
    }

    /// Every function compile `name` lowered or reused, as it reported them.
    fn events(&self, name: &str) -> Result<Vec<LoweringEvent>, Failure> {
        let mut events = Vec::new();
        for entry in fs::read_dir(self.report(name))? {
            let path = entry?.path();
            if path.extension().is_some_and(|suffix| suffix == "event") {
                events.push(decode_lowering_event(&fs::read(path)?)?);
            }
        }
        Ok(events)
    }

    /// The directory a compile writes its checked owners to, under the name the ranked output requires.
    fn graph_output(&self, name: &str) -> PathBuf {
        self.directory(name).join(format!(
            "library{}",
            super::graph_body_output::ranked_executable_suffix()
        ))
    }

    /// Record inputs that select nothing: the compiler context alone.
    fn empty_records(&self, name: &str) -> Result<PathBuf, Failure> {
        let inputs = self.directory(name);
        fs::create_dir_all(&inputs)?;
        fs::write(inputs.join("producer-profile"), "library-record-tests")?;
        Ok(inputs)
    }

    /// Select what compile `name` published, as Oven does after `changed` was edited: the checked owners of every
    /// other module by identity, and every lowered function under the key its own inputs give it.
    fn select_records(&self, name: &str, changed: &str) -> Result<PathBuf, Failure> {
        let inputs = self.empty_records(&format!("selected-after-{name}"))?;
        for event in self.events(name)? {
            fs::write(inputs.join(format!("{}.incnfunction", event.key)), event.product)?;
        }
        let mut selected = BTreeMap::new();
        let mut items = BTreeMap::new();
        for entry in fs::read_dir(self.graph_output(name))? {
            let path = entry?.path();
            let numbered = path
                .file_name()
                .is_some_and(|name| super::graph_body_output::is_compiled_row_name(name.as_encoded_bytes()));
            if !numbered {
                continue;
            }
            if let CompiledBodyOutput::Value(value) = decode_compiled_body_row(&fs::read(&path)?).map_err(unreadable)?
                && value.module != changed
            {
                // Oven stages the body item an owner frame names in the owner's page, as it does here.
                let item = self.staged_item(name, &value.module, &value.body_ir, &mut items)?;
                let page = GraphBodyValue {
                    identity: value.identity.clone(),
                    local: value.local,
                    r#final: value.r#final,
                    body_ir: value.body_ir,
                    item,
                };
                selected.insert(
                    value.identity,
                    internal_models::encode_graph_body_values(&[page]).map_err(unreadable)?,
                );
            }
        }
        assert!(!selected.is_empty(), "the compile published no reusable owner");
        for (identity, page) in selected {
            fs::write(inputs.join(hex::encode(Sha256::digest(identity.as_bytes()))), page)?;
        }
        Ok(inputs)
    }
}

impl Library {
    /// The body item an owner frame names, read from its module's item pack in the compile's output; empty for an
    /// inline body.
    fn staged_item(
        &self,
        name: &str,
        module: &str,
        frame: &[u8],
        packs: &mut BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    ) -> Result<Vec<u8>, Failure> {
        let owner = incan_frontend::typechecker::executable_frames::open_graph_executable_owner(frame)
            .map_err(|error| error.to_string())?;
        let Some(address) = owner.named_item() else {
            return Ok(Vec::new());
        };
        if !packs.contains_key(module) {
            let path = self
                .graph_output(name)
                .join(internal_models::executable_item_pack_path(&module.to_owned()));
            let pack = internal_models_native::executable_item_pack::split_executable_item_pack(&fs::read(path)?)?;
            let items = pack
                .into_iter()
                .map(|item| (hex::encode(Sha256::digest(&item)), item))
                .collect();
            packs.insert(module.to_owned(), items);
        }
        Ok(packs[module]
            .get(&address.digest)
            .cloned()
            .ok_or("the item pack lacks a named body item")?)
    }
}

/// Name a record this test could not read or write.
fn unreadable(fault: internal_models_native::checker_record_models::CodecFault) -> String {
    format!("unusable checked record: {fault:?}")
}

/// The module this test edits; `addend` changes its body and nothing its callers read.
fn edited_source(addend: i64) -> String {
    format!("pub def edited(value: int) -> int:\n    return value + {addend}\n")
}

/// The whole library is checked and lowered once. After a one-line body edit, a compile given the unchanged owners'
/// records checks one body and lowers one function. The records carry no graph snapshot, so the unchanged owners'
/// bodies are reused with no request: their pages carry the items their frames name.
#[test]
fn a_body_edit_checks_and_lowers_only_its_module() -> Result<(), Failure> {
    let library = Library::create()?;
    let inputs = library.empty_records("first-records")?;
    let first = library.compile_recorded("first", &inputs)?;
    assert_eq!(
        (first.checked, first.lowered.len(), first.reused.len()),
        (3, 3, 0),
        "{first:?}"
    );

    let selected = library.select_records("first", "edited.incn")?;
    fs::write(library.scratch.path().join("edited.incn"), edited_source(4))?;
    let second = library.compile_recorded("second", &selected)?;
    assert_eq!(
        (second.checked, second.lowered.len(), second.reused.len()),
        (1, 1, 2),
        "{second:?}"
    );
    Ok(())
}

/// A report alone observes a compile without records: it changes neither what is compiled nor the crate identity,
/// so it starts no incremental session. A compile given records starts one, beside its reports.
#[test]
fn only_a_recorded_library_keeps_an_incremental_session() -> Result<(), Failure> {
    let library = Library::create()?;
    let sessions = |parent: &str| -> Result<Vec<PathBuf>, Failure> {
        Ok(fs::read_dir(library.directory(parent))?
            .map(|entry| entry.map(|entry| entry.path()))
            .filter(|path| !path.as_ref().is_ok_and(|path| path.ends_with("observed")))
            .collect::<Result<_, _>>()?)
    };
    let report = library.directory("observing").join("observed");
    fs::create_dir_all(&report)?;
    library.compile("observed-unit", &[("--plan-record-report", &report)])?;
    assert_eq!(sessions("observing")?, Vec::<PathBuf>::new());

    library.compile_recorded("recorded", &library.empty_records("no-records")?)?;
    let kept = sessions("reports")?;
    assert!(
        kept.len() > 1,
        "a recorded library keeps its session beside its report: {kept:?}"
    );
    Ok(())
}
