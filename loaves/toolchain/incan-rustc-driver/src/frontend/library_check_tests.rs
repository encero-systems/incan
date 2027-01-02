//! A check that is the build's checking: a project's shared library is checked as its build checks it, publishes
//! its checked owners, reports in either format with its body report, and answers for one requested entry.

use std::fs;
use std::path::{Path, PathBuf};

use super::check_observation::CheckSelection;
use super::provider_count_tests::test_sysroot;

type Failure = Box<dyn std::error::Error>;

const NAME: &str = "checked_library";

/// A project's shared library in its scratch project, described as Oven describes one.
struct SharedLibrary {
    scratch: tempfile::TempDir,
    unit: PathBuf,
    sysroot: String,
}

impl SharedLibrary {
    /// A library root and `modules`, each a file name and its source, in one source root.
    fn create(modules: &[(&str, &str)]) -> Result<Self, Failure> {
        Self::create_unit(
            "library",
            ("lib.incn", "pub def library_root() -> int:\n    return 0\n"),
            modules,
        )
    }

    /// A unit of `kind` whose root module is `root`, a file name and its source, with `modules` beside it.
    fn create_unit(kind: &str, root_module: (&str, &str), modules: &[(&str, &str)]) -> Result<Self, Failure> {
        let scratch = tempfile::tempdir()?;
        let root = fs::canonicalize(scratch.path())?;
        fs::write(root.join(root_module.0), root_module.1)?;
        for (file, source) in modules {
            fs::write(root.join(file), source)?;
        }
        let unit = root.join("library.unit.crumb");
        let document = internal_models_native::UnitRecord {
            kind: kind.into(),
            source: root.join(root_module.0).to_string_lossy().into_owned(),
            project_root: root.to_string_lossy().into_owned(),
            source_root: root.to_string_lossy().into_owned(),
            package: NAME.into(),
            version: "0.1.0".into(),
            profile: "debug".into(),
            program_checks: kind == "library",
            ..Default::default()
        };
        fs::write(
            &unit,
            internal_models_native::encode_unit_document(&document).map_err(|error| format!("{error:?}"))?,
        )?;
        Ok(Self {
            unit,
            sysroot: test_sysroot()?,
            scratch,
        })
    }

    /// A folder of this fixture.
    fn directory(&self, name: &str) -> Result<PathBuf, Failure> {
        let directory = self.scratch.path().join(name);
        fs::create_dir_all(&directory)?;
        Ok(directory)
    }

    /// The arguments of a check that publishes its checked output under `name`, before `options`.
    fn arguments(&self, name: &str, options: &[&str]) -> Result<Vec<String>, Failure> {
        let records = self.directory(&format!("{name}-records"))?;
        fs::write(records.join("producer-profile"), "library-check-tests")?;
        let output = self.output(name)?;
        let mut arguments = vec![self.unit.to_string_lossy().into_owned(), self.sysroot.clone()];
        arguments.extend(options.iter().map(|option| (*option).to_owned()));
        arguments.extend([
            "--graph-body-records".to_owned(),
            records.to_string_lossy().into_owned(),
            "--graph-body-output".to_owned(),
            output.to_string_lossy().into_owned(),
        ]);
        Ok(arguments)
    }

    /// Where check `name` publishes, under the name the ranked output requires.
    fn output(&self, name: &str) -> Result<PathBuf, Failure> {
        Ok(self.directory(name)?.join(format!(
            "library.project-source-modules-v1{}",
            super::graph_body_output::ranked_executable_suffix()
        )))
    }

    /// Check through the build's checking, with `entry` when given, and return the check's presentation.
    fn check(&self, name: &str, entry: Option<&str>) -> Result<incan_driver::check::CheckOutput, Failure> {
        Ok(self.check_reporting(name, entry, false, None)?.0)
    }

    /// Check through the build's checking, with `entry` when given and with an editor document when `document`: the
    /// root's, or `document_module`'s when given. Return its presentation and actual body observations.
    fn check_reporting(
        &self,
        name: &str,
        entry: Option<&str>,
        document: bool,
        document_module: Option<&str>,
    ) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Failure> {
        let entry = entry.map(|file| CheckSelection::Program(self.scratch.path().join(file)));
        self.check_selected(name, entry, document, document_module)
    }

    /// Check the selected source reach with the explicit program or module contract supplied by Oven.
    fn check_selected(
        &self,
        name: &str,
        entry: Option<CheckSelection>,
        document: bool,
        document_module: Option<&str>,
    ) -> Result<(incan_driver::check::CheckOutput, incan_driver::check::CheckedBodies), Failure> {
        let arguments = self.arguments(name, &[])?;
        let unit = incan_driver::unit::UnitDescription::read(&self.unit).map_err(|error| error.message)?;
        let dependencies = super::dependencies_with_check_products(&unit, &arguments[2..], true)?;
        let root = fs::canonicalize(self.scratch.path())?;
        let document_module = document_module.map(|file| root.join(file));
        super::check_through_build(
            unit,
            dependencies,
            Path::new(&self.sysroot),
            false,
            entry,
            document,
            document_module,
        )
    }
}

/// The source of a module whose one function returns text from an `-> int` function.
const WRONG_RETURN: &str = "pub def wrong() -> int:\n    return \"text\"\n";

/// Ordinary checks publish checking pairs, including clean owners a later build reuses after a failed check.
/// A check that requests namespace planning also writes its companions from the same checked attempt.
#[test]
fn a_library_check_publishes_only_checking_pairs_per_module() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[
        (
            "steady.incn",
            "pub def steady(value: int) -> int:\n    return value + 2\n",
        ),
        (
            "edited.incn",
            "from steady import steady\n\npub def edited(value: int) -> int:\n    return steady(value) + 1\n",
        ),
    ])?;
    let status = crate::check(&library.arguments("first", &[])?, false)?;
    assert_eq!(status, 0);
    let mut published = 0;
    for entry in fs::read_dir(library.output("first")?)? {
        let entry = entry?;
        if !super::graph_body_output::is_compiled_row_name(entry.file_name().as_encoded_bytes()) {
            continue;
        }
        let row = internal_models_native::decode_compiled_body_row(&fs::read(entry.path())?)
            .map_err(|error| format!("{error:?}"))?;
        let internal_models_native::CompiledBodyOutput::Value(owner) = row else {
            return Err("a check published an executable namespace or fallback".into());
        };
        assert!(owner.body_ir.is_empty(), "a check published an executable owner frame");
        assert!(!owner.local.is_empty() && !owner.r#final.is_empty());
        published += 1;
    }
    assert_eq!(published, 3);
    let sources = internal_models::decode_project_source_modules(&fs::read(
        library
            .output("first")?
            .join(internal_models::project_source_modules_filename()),
    )?)?
    .modules
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(sources["steady"], "steady.incn");
    assert_eq!(sources["edited"], "edited.incn");
    verify_clean_owner_reuse()?;
    verify_requested_planning_companions()?;
    Ok(())
}

/// A check with graph output writes its body report: every top-level function of the library, checked afresh.
#[test]
fn a_library_check_reports_the_bodies_it_checked() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[(
        "steady.incn",
        "pub def steady(value: int) -> int:\n    return value + 2\n",
    )])?;
    let report = library.scratch.path().join("checked-bodies.json");
    let arguments = library.arguments("bodies", &["--checked-bodies", &report.to_string_lossy()])?;
    assert_eq!(crate::check(&arguments, false)?, 0);
    let bodies: serde_json::Value = serde_json::from_slice(&fs::read(&report)?)?;
    assert_eq!(
        (bodies["checked"].as_u64(), bodies["reused"].as_u64()),
        (Some(2), Some(0)),
        "{bodies}"
    );
    Ok(())
}

/// A check with graph output gives the JSON report a check without it gives: the diagnostic and the failed status.
#[test]
fn a_library_check_gives_its_json_report() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[("wrong.incn", WRONG_RETURN)])?;
    let arguments = library.arguments("json", &["--format", "json"])?;
    assert_eq!(crate::check(&arguments, false)?, 1);
    let output = library.check("json-report", None)?;
    let json = output.json.ok_or("the check gave no JSON report")?;
    let report: serde_json::Value = serde_json::from_str(&json)?;
    assert_eq!(report["ok"], serde_json::Value::Bool(false), "{json}");
    assert!(
        json.contains("wrong.incn") && json.contains("Return type mismatch"),
        "{json}"
    );
    assert_eq!(output.exit_code, 1);
    Ok(())
}

/// Entry diagnostics stay in its reach, while the report preserves every body the library physically checked.
#[test]
fn an_entry_reports_only_the_modules_it_reaches() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[
        ("first.incn", "pub def one() -> int:\n    return 1\n"),
        (
            "main.incn",
            "from first import one\n\n\ndef main() -> None:\n    println(one())\n",
        ),
        ("wrong.incn", WRONG_RETURN),
        (
            "other.incn",
            "from wrong import wrong\n\n\ndef main() -> None:\n    println(wrong())\n",
        ),
    ])?;
    let (reached, bodies) = library.check_reporting("main", Some("main.incn"), false, None)?;
    assert_eq!(
        bodies.modules.len(),
        5,
        "cold checking outside the entry was hidden: {bodies:?}"
    );
    assert_eq!(
        bodies.modules.iter().map(|module| module.checked.len()).sum::<usize>(),
        5
    );
    assert!(bodies.modules.iter().all(|module| module.reused.is_empty()));
    assert_eq!(reached.exit_code, 0, "{:?}", reached.human_message);
    let other = library.check("other", Some("other.incn"))?;
    assert_eq!(other.exit_code, 1);
    let message = other.human_message.unwrap_or_default();
    assert!(message.contains("wrong.incn:2:5"), "{message}");
    Ok(())
}

/// An entry module without `main` is refused with its build's words and no position, even when an unrelated module
/// fails checking.
#[test]
fn an_entry_without_main_is_refused_as_its_build_is() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[
        ("values.incn", "pub def value() -> int:\n    return 1\n"),
        ("wrong.incn", WRONG_RETURN),
    ])?;
    let selected = CheckSelection::Module(library.scratch.path().join("values.incn"));
    let (module, _) = library.check_selected("module", Some(selected), false, None)?;
    assert_eq!(module.exit_code, 0, "{:?}", module.human_message);
    let output = library.check("values", Some("values.incn"))?;
    assert_missing_entry_report(&output)?;
    assert_eq!(output.exit_code, 1);
    assert_eq!(
        output.human_message.as_deref(),
        Some("selected program has no main entrypoint")
    );
    Ok(())
}

/// A declared program needs its authored main even when its filename selected the test dependency environment.
/// A generated test harness must never satisfy that program's entry requirement. An ordinary module function named
/// `main` keeps its own signature, while selecting it as a program still enforces the process ABI.
#[test]
fn a_program_check_without_main_is_refused_as_its_build_is() -> Result<(), Failure> {
    for (kind, file) in [("program", "main.incn"), ("test", "test_values.incn")] {
        let program = SharedLibrary::create_unit(
            kind,
            (
                file,
                "from values import value\n\n\ndef shown() -> int:\n    return value()\n\n\ndef test_value(absent: int) -> None:\n    pass\n",
            ),
            &[("values.incn", "pub def value() -> int:\n    return 1\n")],
        )?;
        if kind == "program" {
            let selected = CheckSelection::Module(program.scratch.path().join(file));
            let (module, _) = program.check_selected("source", Some(selected), false, None)?;
            assert_eq!(module.exit_code, 0, "{:?}", module.human_message);
        }
        let output = program.check("own", Some(file))?;
        assert_missing_entry_report(&output)?;
        assert_eq!(output.exit_code, 1, "{kind}: {:?}", output.human_message);
        assert_eq!(
            output.human_message.as_deref(),
            Some("selected program has no main entrypoint")
        );
    }
    for (source, refused) in [
        ("def main[T](value: T) -> T:\n    return value\n", "return None, int"),
        ("def main() -> str:\n    return \"ordinary\"\n", "return None, int"),
        ("def main() -> int:\n    return 4294967296\n", "exit status"),
    ] {
        for kind in ["program", "library"] {
            let program = SharedLibrary::create_unit(kind, ("main.incn", source), &[])?;
            let selected = CheckSelection::Module(program.scratch.path().join("main.incn"));
            let (module, _) = program.check_selected("module", Some(selected), false, None)?;
            assert_eq!(module.exit_code, 0, "{kind}: {source}: {:?}", module.human_message);
            let output = program.check("declared-program", Some("main.incn"))?;
            assert_eq!(output.exit_code, 1, "{kind}: {source}: {:?}", output.human_message);
            let report = output.json.ok_or("declared program check printed no JSON report")?;
            assert!(report.contains(refused), "{kind}: {source}: {report}");
        }
    }

    Ok(())
}

/// A missing entry is a reproducible source refusal in the existing public report, with the selected source owner.
fn assert_missing_entry_report(output: &incan_driver::check::CheckOutput) -> Result<(), Failure> {
    let json = output
        .json
        .as_ref()
        .ok_or("missing entry check printed no JSON report")?;
    let report: serde_json::Value = serde_json::from_str(json)?;
    assert_eq!(report["schema_version"], 2);
    assert_eq!(report["ok"], false);
    assert_eq!(
        report["diagnostics"][0]["message"],
        "selected program has no main entrypoint"
    );
    assert!(
        report["diagnostics"][0]["primary_span"]["file"]
            .as_str()
            .is_some_and(|file| file.ends_with(".incn"))
    );
    assert!(output.reproducible);
    Ok(())
}

/// A check with graph output carries the editor document of the unit's root module in its JSON report, as a check
/// without it does.
#[test]
fn a_library_check_carries_its_root_editor_document() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[])?;
    let output = library.check_reporting("document", None, true, None)?.0;
    assert_eq!(output.exit_code, 0, "{:?}", output.human_message);
    let json = output.json.ok_or("the check gave no JSON report")?;
    let report: serde_json::Value = serde_json::from_str(&json)?;
    assert!(report["editor_document"].is_object(), "{json}");
    Ok(())
}

/// A library checked whole for an editor that opened one of its modules carries that module's editor document, never
/// the library root's: the editor pairs the document with the bytes of its buffer.
#[test]
fn a_library_check_carries_the_editor_document_of_the_opened_module() -> Result<(), Failure> {
    use sha2::{Digest, Sha256};

    let helper = "pub def helper_value() -> int:\n    return 2\n";
    let library = SharedLibrary::create(&[("helper.incn", helper)])?;
    let output = library.check_reporting("opened", None, true, Some("helper.incn"))?.0;
    assert_eq!(output.exit_code, 0, "{:?}", output.human_message);
    let json = output.json.ok_or("the check gave no JSON report")?;
    let report: serde_json::Value = serde_json::from_str(&json)?;
    let expected = format!("{:x}", Sha256::digest(helper.as_bytes()));
    assert_eq!(report["editor_document"]["source_sha256"], expected, "{json}");
    Ok(())
}

/// Failed checking retains the clean modules' owner pairs. A later source build restores those owners even though
/// the failed check deliberately wrote no executable namespace or frame.
fn verify_clean_owner_reuse() -> Result<(), Failure> {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;

    let library = SharedLibrary::create_unit(
        "library",
        (
            "lib.incn",
            "from steady import steady\nfrom wrong import wrong\n\npub def total() -> int:\n    return steady() + wrong()\n",
        ),
        &[
            ("steady.incn", "pub def steady() -> int:\n    return 2\n"),
            ("wrong.incn", WRONG_RETURN),
        ],
    )?;
    assert_eq!(crate::check(&library.arguments("failed", &[])?, false)?, 1);
    let records = library.directory("clean-records")?;
    fs::write(records.join("producer-profile"), "library-check-tests")?;
    let mut modules = BTreeSet::new();
    let mut kept = BTreeSet::new();
    for entry in fs::read_dir(library.output("failed")?)? {
        let entry = entry?;
        if !super::graph_body_output::is_compiled_row_name(entry.file_name().as_encoded_bytes()) {
            continue;
        }
        if let internal_models_native::CompiledBodyOutput::Value(owner) =
            internal_models_native::decode_compiled_body_row(&fs::read(entry.path())?)
                .map_err(|error| format!("{error:?}"))?
        {
            modules.insert(owner.module);
            let page =
                internal_models_native::encode_graph_checking_pair(&owner.identity, &owner.local, &owner.r#final)
                    .map_err(|error| format!("{error:?}"))?;
            fs::write(
                records.join(hex::encode(Sha256::digest(owner.identity.as_bytes()))),
                page,
            )?;
            kept.insert(owner.identity);
        }
    }
    assert_eq!(modules, BTreeSet::from(["steady.incn".to_owned()]));
    fs::write(
        library.scratch.path().join("wrong.incn"),
        "pub def wrong() -> int:\n    return 3\n",
    )?;
    let counts = library.scratch.path().join("rebuilt-counts.crumb");
    let report = library.directory("rebuilt-report")?;
    let output = library.scratch.path().join("librebuilt.rlib");
    let args = vec![
        library.unit.to_string_lossy().into_owned(),
        NAME.to_owned(),
        output.to_string_lossy().into_owned(),
        library.sysroot.clone(),
        "--no-codegraph".into(),
        "--native-library-reuse-request".into(),
        super::provider_count_tests::authored_source_request(
            library.scratch.path(),
            &["lib.incn", "steady.incn", "wrong.incn"],
        )?,
        "--checked-body-counts".into(),
        counts.to_string_lossy().into_owned(),
        "--graph-body-records".into(),
        records.to_string_lossy().into_owned(),
        "--plan-record-products".into(),
        records.to_string_lossy().into_owned(),
        "--graph-body-output".into(),
        library.output("rebuilt")?.to_string_lossy().into_owned(),
        "--plan-record-report".into(),
        report.to_string_lossy().into_owned(),
    ];
    super::compile_unit(&args, false, None)?;
    let checked = internal_models::decode_provider_body_tally(
        &fs::read(&counts)?,
        &args[0],
        &counts.to_string_lossy().into_owned(),
    )?;
    assert_eq!(checked, 2, "the build rechecked a clean module");
    let report_path = PathBuf::from(format!(
        "{}{}",
        library.output("rebuilt")?.display(),
        internal_models_native::checker_report_suffix()
    ));
    let report = internal_models_native::decode_checker_counts(&fs::read(report_path)?)?;
    assert_eq!(report.restored.into_iter().collect::<BTreeSet<_>>(), kept);
    Ok(())
}

/// A source check requested with planning writes one companion for each newly checked namespace, from that same
/// attempt's owned Body IR, before returning its diagnostics.
fn verify_requested_planning_companions() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[("steady.incn", "pub def steady() -> int:\n    return 2\n")])?;
    let bakery = library.directory("bakery")?;
    let records = library.directory("planning-records")?;
    fs::write(records.join("producer-profile"), "library-check-tests")?;
    fs::write(
        records.join(internal_models_native::namespace_layout_reference_filename()),
        internal_models_native::encode_namespace_references(&[])?,
    )?;
    let output = library.output("planning")?;
    let args = vec![
        library.unit.to_string_lossy().into_owned(),
        library.sysroot.clone(),
        "--graph-body-records".into(),
        records.to_string_lossy().into_owned(),
        "--graph-body-output".into(),
        output.to_string_lossy().into_owned(),
        "--bakery-root".into(),
        bakery.to_string_lossy().into_owned(),
    ];
    assert_eq!(crate::check(&args, false)?, 0);
    let companions = output.join(internal_models_native::namespace_layout_output_directory());
    for source in ["lib.incn", "steady.incn"] {
        use sha2::{Digest, Sha256};
        let path = companions.join(hex::encode(Sha256::digest(source.as_bytes())));
        assert!(
            !fs::read(path)?.is_empty(),
            "the check left {source} without its planning companion"
        );
    }
    Ok(())
}

/// A check of a unit with its own Rust crate checks each call against the signature that crate declares: a wrong
/// call is an ordinary, reproducible refusal at the call, never a missing type. A source-module check without main
/// still completes Rust analysis; selecting that source as a declared program retains its entry refusal.
#[test]
fn a_check_reads_its_own_rust_crate() -> Result<(), Failure> {
    let program = SharedLibrary::create_unit(
        "program",
        (
            "main.incn",
            "from rust::pair_native import from_rust\n\n\npub def from_incan() -> int:\n    return 17\n\n\n\
             def main() -> None:\n    println(from_rust(\"two\"))\n",
        ),
        &[],
    )?;
    let root = fs::canonicalize(program.scratch.path())?;
    let native = root.join("native.rs");
    fs::write(
        &native,
        "pub fn from_rust(added: i64) -> i64 {\n    crate::from_incan() + added\n}\n",
    )?;
    let dependencies = program.directory("private")?.join("analysis.d");
    let mut request = own_rust_crate_request(&root, &native, &dependencies);
    let path = root.join("request.crumb");
    fs::write(&path, internal_models::encode_mixed_rust_request(&request)?)?;
    let unit = incan_driver::unit::UnitDescription::read(&program.unit).map_err(|error| error.message)?;
    let options = ["--mixed-rust-request".to_owned(), path.display().to_string()];
    let dependencies = super::dependencies_with_check_products(&unit, &options, true)?;
    let entry = Some(CheckSelection::Program(root.join("main.incn")));
    let sysroot = Path::new(&program.sysroot);
    let (output, _) = super::check_through_build(unit, dependencies, sysroot, false, entry, false, None)?;
    let report = output.json.ok_or("the wrong call has no JSON report")?;
    assert!(output.exit_code == 1 && output.reproducible, "{report}");
    let report: serde_json::Value = serde_json::from_str(&report)?;
    let refusal = &report["diagnostics"][0];
    assert_eq!(refusal["code"], "INCAN-T0001", "{report}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|message| message.contains("from_rust")),
        "{report}"
    );
    assert_eq!(refusal["primary_span"]["start"]["line"], 9, "{report}");

    // A module needs no process entry, but its Rust half must still finish analysis.
    request.dependencies = Some(root.join("private/module-analysis.d").display().to_string());
    fs::write(&path, internal_models::encode_mixed_rust_request(&request)?)?;
    fs::write(root.join("main.incn"), "pub def from_incan() -> int:\n    return 17\n")?;
    let run = |selection| -> Result<_, Failure> {
        let unit = incan_driver::unit::UnitDescription::read(&program.unit).map_err(|error| error.message)?;
        let dependencies = super::dependencies_with_check_products(&unit, &options, true)?;
        Ok(super::check_through_build(unit, dependencies, sysroot, false, Some(selection), false, None)?.0)
    };
    let module = run(CheckSelection::Module(root.join("main.incn")))?;
    assert_eq!(module.exit_code, 0, "{:?}", module.human_message);
    assert!(
        root.join("private/module-analysis.d").is_file(),
        "the module never finished its shared Rust session"
    );
    let declared = run(CheckSelection::Program(root.join("main.incn")))?;
    assert_missing_entry_report(&declared)?;

    verify_native_check_diagnostics(&root, &native, run)
}

/// The analysis-only request of a unit whose own Rust crate is the one file `native`.
fn own_rust_crate_request(root: &Path, native: &Path, dependencies: &Path) -> internal_models::MixedRustRequest {
    internal_models::MixedRustRequest {
        root: root.display().to_string(),
        source: native.display().to_string(),
        name: "pair_native".into(),
        edition: "2024".into(),
        arguments: Vec::new(),
        environment: Vec::new(),
        dependencies: Some(dependencies.display().to_string()),
        analysis_only: true,
        graph: None,
        incan_graph: None,
    }
}

/// A library with its own Rust crate is checked without the authored inputs its publication needs, from its root and
/// from one of its modules, which keeps its own name beside `lib.incn`. Rust calls a function of either module by its
/// source name.
#[test]
fn a_library_check_reads_its_own_rust_crate() -> Result<(), Failure> {
    let root_source = "from rust::pair_native import from_rust\n\n\npub def from_incan() -> int:\n    return 17\n\n\n\
                       pub def both() -> int:\n    return from_rust(2)\n";
    let library = SharedLibrary::create_unit("library", ("lib.incn", root_source), &[])?;
    let root = fs::canonicalize(library.scratch.path())?;
    let native = root.join("native.rs");
    fs::write(
        &native,
        "pub fn from_rust(added: i64) -> i64 {\n    crate::from_incan() + added\n}\n",
    )?;
    let path = root.join("request.crumb");
    let options = ["--mixed-rust-request".to_owned(), path.display().to_string()];
    let private = library.directory("private")?;
    let run = |name: &str, kind, source: &str, selection| -> Result<_, Failure> {
        let dependencies = private.join(format!("{name}.d"));
        let request = own_rust_crate_request(&root, &native, &dependencies);
        fs::write(&path, internal_models::encode_mixed_rust_request(&request)?)?;
        let mut unit = incan_driver::unit::UnitDescription::read(&library.unit).map_err(|error| error.message)?;
        unit.kind = kind;
        unit.source = root.join(source);
        let products = super::dependencies_with_check_products(&unit, &options, true)?;
        let (output, _) = super::check_through_build(
            unit,
            products,
            Path::new(&library.sysroot),
            false,
            selection,
            false,
            None,
        )?;
        assert_eq!(output.exit_code, 0, "{name}: {:?}", output.human_message);
        assert!(
            dependencies.is_file(),
            "{name}: the check never finished its Rust analysis"
        );
        Ok(())
    };
    run("library", super::UnitKind::Library, "lib.incn", None)?;

    // Oven describes a module that is no library root as a program without a declared entry.
    fs::write(
        root.join("helper.incn"),
        "pub def other(n: int) -> int:\n    return n + 1\n",
    )?;
    fs::write(&native, "pub fn from_rust(added: i64) -> i64 {\n    17 + added\n}\n")?;
    let module = Some(CheckSelection::Module(root.join("helper.incn")));
    run("module", super::UnitKind::Program, "helper.incn", module)?;

    // Both languages call a function of the second module, from a library root and from a program's source.
    fs::write(
        &native,
        "pub fn from_rust(added: i64) -> i64 {\n    crate::from_incan() + crate::other(added)\n}\n",
    )?;
    let both = root_source.replace(
        "\n\n\npub def from_incan",
        "\nfrom helper import other\n\n\npub def from_incan",
    );
    let both = both.replace("from_rust(2)", "from_rust(2) + other(1)");
    fs::write(root.join("lib.incn"), &both)?;
    run("modules", super::UnitKind::Library, "lib.incn", None)?;
    fs::write(root.join("main.incn"), &both)?;
    let program = Some(CheckSelection::Module(root.join("main.incn")));
    run("program-modules", super::UnitKind::Program, "main.incn", program)
}

/// A library build publishes declaration positions, so it refuses to publish them without Oven's authored inputs.
#[test]
fn a_library_build_without_authored_inputs_is_refused() -> Result<(), Failure> {
    let library = SharedLibrary::create(&[])?;
    let output = library.scratch.path().join("libunproven.rlib");
    let arguments = [
        library.unit.to_string_lossy().into_owned(),
        NAME.to_owned(),
        output.to_string_lossy().into_owned(),
        library.sysroot.clone(),
        "--no-codegraph".to_owned(),
    ];
    let refusal = match super::compile_unit(&arguments, false, None) {
        Ok(_) => return Err("the library was published without its authored inputs".into()),
        Err(error) => error.to_string(),
    };
    assert!(refusal.contains("require Oven's authored source inputs"), "{refusal}");
    assert!(!output.exists(), "the refused library left its archive");
    Ok(())
}

/// The same request-local collector keeps Rust codes, multiple authored files and uncoded errors.
fn verify_native_check_diagnostics(
    root: &Path,
    native: &Path,
    run: impl Fn(CheckSelection) -> Result<incan_driver::check::CheckOutput, Failure>,
) -> Result<(), Failure> {
    fs::write(
        native,
        "pub fn from_rust(added: i64) -> i64 {\n    crate::from_incan() + missing\n}\n",
    )?;
    let refused = run(CheckSelection::Module(root.join("main.incn")))?;
    assert_eq!(refused.exit_code, 1, "the module skipped Rust analysis");
    assert!(!refused.reproducible, "a Rust refusal must not authorize replay");
    let report: serde_json::Value = serde_json::from_str(&refused.json.ok_or("Rust errors have no JSON report")?)?;
    assert_eq!(report["schema_version"], 2, "{report}");
    assert_eq!(report["ok"], false, "{report}");
    let diagnostics = report["diagnostics"]
        .as_array()
        .ok_or("Rust diagnostics are not an array")?;
    let error = diagnostics
        .iter()
        .find(|item| item["code"] == "E0425")
        .ok_or("E0425 was discarded")?;
    assert_eq!(error["explain"], "incan explain E0425", "{report}");
    assert_eq!(error["severity"], "error", "{report}");
    assert_eq!(error["primary_span"]["file"], native.display().to_string(), "{report}");
    assert_eq!(error["primary_span"]["start"]["line"], 2, "{report}");

    // Separate authored Rust files and a code-less macro error keep their own places and messages.
    fs::write(native, "mod other;\npub fn from_rust(_: i64) -> i64 { missing_root }\n")?;
    let other_source = "\u{feff}// α\r\npub fn other() -> i64 {\r\n    missing_other\r\n}\r\n";
    fs::write(root.join("other.rs"), other_source)?;
    let output = run(CheckSelection::Module(root.join("main.incn")))?;
    let report: serde_json::Value = serde_json::from_str(&output.json.ok_or("two Rust files have no report")?)?;
    let errors: Vec<_> = report["diagnostics"]
        .as_array()
        .ok_or("missing diagnostics")?
        .iter()
        .filter(|item| item["code"] == "E0425")
        .collect();
    assert_eq!(errors.len(), 2, "{report}");
    for (file, line) in [(native, 2), (root.join("other.rs").as_path(), 3)] {
        assert!(
            errors
                .iter()
                .any(|item| item["primary_span"]["file"] == file.display().to_string()
                    && item["primary_span"]["start"]["line"] == line),
            "{report}"
        );
    }
    let other = errors
        .iter()
        .find(|item| item["primary_span"]["file"] == root.join("other.rs").display().to_string())
        .ok_or("the second file's diagnostic was discarded")?;
    assert_eq!(other["primary_span"]["start"]["column"], 5, "{report}");
    assert_eq!(
        other["primary_span"]["start"]["offset"],
        other_source.find("missing_other").ok_or("no token")?,
        "{report}"
    );
    fs::write(
        native,
        "compile_error!(\"repair this Rust source\");\npub fn from_rust(_: i64) -> i64 { 0 }\n",
    )?;
    let output = run(CheckSelection::Module(root.join("main.incn")))?;
    let report: serde_json::Value = serde_json::from_str(&output.json.ok_or("code-less Rust error has no report")?)?;
    let error = &report["diagnostics"][0];
    assert_eq!(error["code"], "INCAN-R0001", "{report}");
    assert_eq!(error["message"], "repair this Rust source", "{report}");
    assert_eq!(error["primary_span"]["start"]["line"], 1, "{report}");

    // A type mismatch is diagnosed during Rust body analysis, after the Incan continuation has succeeded.
    fs::write(native, "pub fn from_rust(_: i64) -> i64 { \"wrong\" }\n")?;
    let output = run(CheckSelection::Module(root.join("main.incn")))?;
    assert_eq!(output.exit_code, 1);
    assert!(!output.reproducible);
    let report: serde_json::Value = serde_json::from_str(&output.json.ok_or("Rust analysis has no report")?)?;
    assert!(
        report["diagnostics"]
            .as_array()
            .ok_or("missing diagnostics")?
            .iter()
            .any(|item| item["code"] == "E0308"),
        "{report}"
    );

    // The shared crate caps Rust's lints, whose findings would include the written Incan declarations, and a later
    // check owns a fresh collection.
    fs::write(native, "pub fn from_rust(added: i64) -> i64 { 0 }\n")?;
    let output = run(CheckSelection::Module(root.join("main.incn")))?;
    assert_eq!(output.exit_code, 0, "{:?}", output.human_message);
    let report: serde_json::Value = serde_json::from_str(&output.json.ok_or("the passing check has no report")?)?;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(
        report["diagnostics"].as_array().map(Vec::len),
        Some(0),
        "the check kept an earlier diagnostic or reported a lint: {report}"
    );
    Ok(())
}
