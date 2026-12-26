//! A Rust caller of an Incan-lowered function, built against two passing choices of the same function.
//!
//! The fixture `lowered` stands for a lowered library: it publishes its functions and its model under stable Incan
//! export names at its root, as every library the compiler lowers does, and holds one hand-written Rust function, as a
//! mixed Loaf does. It is built once with `total` lending its inputs and once taking them owned. The
//! fixture `calls` reproduces the expansion of `incan_semantics_core::incan_call!` that the check reads (an argument
//! held by `Held::new(..)` and passed by `.pass()`); the forms the kernel fills are tested beside the kernel's macro.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use incan_semantics_core::INCAN_SYMBOL_RUST_PREFIX;
use incan_semantics_core::lowered_calls::{CALL_MACRO, CHECK_MARKER};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The lowered library in the lent form; the owned form replaces the signature of `total`.
const LENT: &str = r#"#[derive(Clone)]
pub struct Model(pub u8);
impl Model {
    pub fn get(&self) -> u8 {
        self.0
    }
}
pub fn total(rows: &Vec<u8>, model: &Model) -> usize {
    rows.len() + model.0 as usize
}
pub fn marker() -> u8 {
    1
}
"#;
const LENT_SIGNATURE: &str = "pub fn total(rows: &Vec<u8>, model: &Model)";
const OWNED_SIGNATURE: &str = "pub fn total(rows: Vec<u8>, model: Model)";

/// The call form's expansion shape: a held argument fills an owned or a lent parameter, or is copied for an owned one.
const CALLS: &str = r#"pub struct Held<H>(Option<H>);
impl<H> Held<H> {
    pub fn new(argument: H) -> Self {
        Self(Some(argument))
    }
    pub fn pass<'a, P: Lowered<'a, H>>(&'a mut self) -> P {
        P::from_held(self)
    }
}
pub trait Lowered<'a, H>: Sized {
    fn from_held(held: &'a mut Held<H>) -> Self;
}
impl<'a, T> Lowered<'a, T> for T {
    fn from_held(held: &'a mut Held<T>) -> Self {
        held.0.take().unwrap()
    }
}
impl<'a, T> Lowered<'a, T> for &'a T {
    fn from_held(held: &'a mut Held<T>) -> Self {
        held.0.as_ref().unwrap()
    }
}
impl<'a, 'b, T: Clone> Lowered<'a, &'b T> for T {
    fn from_held(held: &'a mut Held<&'b T>) -> Self {
        (*held.0.as_ref().unwrap()).clone()
    }
}
#[macro_export]
macro_rules! MACRO {
    ($($callee:ident)::+ ( $($argument:expr),* $(,)? )) => {
        $($callee)::+ ( $($crate::Held::new($argument).pass()),* )
    };
}
"#;

/// A caller through the call form; after the marker line, line 5 lends both arguments and line 7 gives them away.
const THROUGH_THE_FORM: &str = r#"use calls::MACRO;
pub fn run(rows: Vec<u8>, model: lowered::Model) -> usize {
    let first = MACRO!(lowered::Model::get(&model)) as usize + MACRO!(lowered::marker()) as usize;
    let lent = MACRO!(lowered::total(&rows, &model));
    let _ = MACRO!(lowered::marker());
    first + lent + MACRO!(lowered::total(rows, model))
}
"#;

/// A caller that spells the lent signature; after the marker line: a method call (line 3), a function value (4) and
/// two calls (5, 6). Its call of the hand-written `rust_helper` is not the check's concern.
const DIRECT: &str = r#"pub fn run(rows: Vec<u8>, model: lowered::Model) -> usize {
    let first = model.get() as usize;
    let call = lowered::marker;
    assert!(lowered::marker() == 1);
    first + call() as usize + lowered::total(&rows, &model) + lowered::rust_helper(&rows)
}
"#;

/// What the check reported for one crate: each refusal's message and line, and each copy's message and line.
#[derive(Default)]
struct Reported {
    asked: bool,
    refused: Vec<(String, usize)>,
    copied: Vec<(String, usize)>,
    /// The refusal error, if any: its sites and its notes, which name each caller's line.
    error: Option<(usize, Vec<String>)>,
}

struct Observe {
    reported: Option<Reported>,
}

impl rustc_driver::Callbacks for Observe {
    fn after_analysis(
        &mut self,
        _compiler: &rustc_interface::interface::Compiler,
        tcx: rustc_middle::ty::TyCtxt<'_>,
    ) -> rustc_driver::Compilation {
        let line = |span: rustc_span::Span| tcx.sess.source_map().lookup_char_pos(span.lo()).line;
        self.reported = Some(match super::findings(tcx) {
            None => Reported::default(),
            Some(findings) => Reported {
                asked: true,
                error: findings.refusal(tcx).map(|error| {
                    let sites = error.span.primary_spans().len();
                    let notes = error
                        .children
                        .iter()
                        .map(|note| format!("{:?}", note.messages))
                        .collect();
                    error.cancel();
                    (sites, notes)
                }),
                refused: findings
                    .refused
                    .iter()
                    .map(|refusal| (refusal.message(tcx), line(refusal.span)))
                    .collect(),
                copied: findings
                    .copied
                    .iter()
                    .map(|copied| (copied.message(tcx), line(copied.span)))
                    .collect(),
            },
        });
        rustc_driver::Compilation::Stop
    }
}

/// One rlib built by the pinned compiler, as Oven builds a dependency.
fn library(
    sysroot: &Path,
    directory: &Path,
    name: &str,
    source: &str,
    externs: &[(&str, &Path)],
) -> TestResult<PathBuf> {
    fs::create_dir_all(directory)?;
    let input = directory.join(format!("{name}.rs"));
    let output = directory.join(format!("lib{name}.rlib"));
    fs::write(&input, source)?;
    let mut command = Command::new(crate::identity::compiler_program(sysroot));
    command
        .arg("--sysroot")
        .arg(sysroot)
        .args(["--edition=2024", "--crate-type=rlib", "--crate-name", name, "-o"])
        .arg(&output)
        .arg(&input);
    for (crate_name, rlib) in externs {
        command.arg("--extern").arg(format!("{crate_name}={}", rlib.display()));
    }
    let result = command.output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    Ok(output)
}

/// Analyze a caller with this driver's check; `Err` when rustc refuses the caller before the check runs.
fn analyze(sysroot: &Path, directory: &Path, source: &str, externs: &[(&str, &Path)]) -> TestResult<Reported> {
    let input = directory.join("caller.rs");
    fs::write(&input, source)?;
    let mut arguments = vec![
        "incan-rustc-driver".to_owned(),
        "--sysroot".into(),
        sysroot.display().to_string(),
        "--edition=2024".into(),
        "--crate-type=rlib".into(),
        "--crate-name=caller".into(),
        format!("--out-dir={}", directory.display()),
    ];
    for (crate_name, rlib) in externs {
        arguments.push(format!("--extern={crate_name}={}", rlib.display()));
    }
    arguments.push(input.display().to_string());
    let mut observe = Observe { reported: None };
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&arguments, &mut observe))
        .map_err(|_| "rustc refused the caller")?;
    observe.reported.ok_or_else(|| "rustc refused the caller".into())
}

/// The two lowered forms of `lowered`, and the call-form fixture.
struct Fixtures {
    _directory: tempfile::TempDir,
    sysroot: PathBuf,
    lent: PathBuf,
    owned: PathBuf,
    calls: PathBuf,
    root: PathBuf,
}

/// Compile the lent and owned forms of `lowered` and the call-form fixture into a new temporary folder.
fn fixtures() -> TestResult<Fixtures> {
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let directory = tempfile::tempdir()?;
    let root = directory.path().to_path_buf();
    let prefix = INCAN_SYMBOL_RUST_PREFIX;
    let export = format!(
        "pub use crate::total as {prefix}00;\npub use crate::marker as {prefix}01;\n\
         pub use crate::Model as {prefix}02;\npub fn rust_helper(rows: &Vec<u8>) -> usize {{\n    rows.len()\n}}\n"
    );
    let lent = library(&sysroot, &root.join("lent"), "lowered", &format!("{LENT}{export}"), &[])?;
    let owned_source = format!("{}{export}", LENT.replace(LENT_SIGNATURE, OWNED_SIGNATURE));
    let owned = library(&sysroot, &root.join("owned"), "lowered", &owned_source, &[])?;
    let calls = library(
        &sysroot,
        &root.join("calls"),
        "calls",
        &CALLS.replace("MACRO", CALL_MACRO),
        &[],
    )?;
    Ok(Fixtures {
        _directory: directory,
        sysroot,
        lent,
        owned,
        calls,
        root,
    })
}

/// A caller asks for the check with the marker `check_lowered_calls!()` declares.
fn asking(source: &str) -> String {
    format!(
        "const {CHECK_MARKER}: () = ();\n{}",
        source.replace("MACRO", CALL_MACRO)
    )
}

/// The same caller through the call form builds against the lent and the owned lowering of `total`; only the owned
/// one copies, and the check names the two lent arguments it copies.
#[test]
fn a_caller_through_the_call_form_builds_against_both_passing_choices() -> TestResult {
    let fixtures = fixtures()?;
    let source = asking(THROUGH_THE_FORM);
    for (form, lowered) in [("lent", &fixtures.lent), ("owned", &fixtures.owned)] {
        let directory = fixtures.root.join(format!("through-{form}"));
        fs::create_dir_all(&directory)?;
        let externs = [("lowered", lowered.as_path()), ("calls", fixtures.calls.as_path())];
        let reported = analyze(&fixtures.sysroot, &directory, &source, &externs)?;
        assert!(reported.asked);
        assert!(reported.refused.is_empty(), "{form}: {:?}", reported.refused);
        let expected = if form == "owned" {
            let message =
                format!("`{CALL_MACRO}!` copies this lent argument: the Incan-lowered `lowered::total` takes it owned");
            vec![(message.clone(), 5), (message, 5)]
        } else {
            Vec::new()
        };
        assert_eq!(reported.copied, expected, "{form}");
    }
    Ok(())
}

/// A caller that spells the lent signature builds against it only, and the check refuses each of its references at
/// the caller's line, naming the callee. Against the owned lowering rustc refuses it before any check.
#[test]
fn a_direct_caller_is_refused_and_breaks_when_the_choice_changes() -> TestResult {
    let fixtures = fixtures()?;
    let source = asking(DIRECT);
    let directory = fixtures.root.join("direct-lent");
    fs::create_dir_all(&directory)?;
    let reported = analyze(
        &fixtures.sysroot,
        &directory,
        &source,
        &[("lowered", fixtures.lent.as_path())],
    )?;
    let refusal = |callee: &str| {
        format!(
            "`{callee}` is lowered from Incan source, and this crate calls it outside `{CALL_MACRO}!`: its parameters \
             take whatever passing form the compiler chooses"
        )
    };
    assert_eq!(
        reported.refused,
        vec![
            (refusal("lowered::Model::get"), 3),
            (refusal("lowered::marker"), 4),
            (refusal("lowered::marker"), 5),
            (refusal("lowered::total"), 6),
        ]
    );
    let (sites, notes) = reported.error.ok_or("the direct caller is not refused")?;
    assert_eq!(sites, 4, "one error holds every site");
    assert_eq!(notes.len(), 4, "{notes:?}");
    for (note, (callee, line)) in notes.iter().zip([
        ("lowered::Model::get", 3),
        ("lowered::marker", 4),
        ("lowered::marker", 5),
        ("lowered::total", 6),
    ]) {
        let place = format!(":{line}:");
        assert!(note.contains(&place) && note.contains(&format!("`{callee}`")), "{note}");
    }
    let directory = fixtures.root.join("direct-owned");
    fs::create_dir_all(&directory)?;
    assert!(
        analyze(
            &fixtures.sysroot,
            &directory,
            &source,
            &[("lowered", fixtures.owned.as_path())]
        )
        .is_err()
    );
    Ok(())
}

/// A crate without the marker is not checked, so a compiler generation without the check and one with it accept the
/// same unconverted crate.
#[test]
fn a_crate_that_does_not_ask_is_not_checked() -> TestResult {
    let fixtures = fixtures()?;
    let directory = fixtures.root.join("unasked");
    fs::create_dir_all(&directory)?;
    let reported = analyze(
        &fixtures.sysroot,
        &directory,
        DIRECT,
        &[("lowered", fixtures.lent.as_path())],
    )?;
    assert!(!reported.asked);
    Ok(())
}
