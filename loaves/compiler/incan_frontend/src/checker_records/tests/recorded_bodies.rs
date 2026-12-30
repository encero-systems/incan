//! A checked body comes back from its published record after an edit it does not depend on, and is checked again after
//! a change of a declaration it does depend on. Each case changes the provider its body imports, and each runs with
//! that provider's source in the check, with its published interface alone, and with it installed as a package.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{TypeChecker, installed_provider, program, selected_graph_record};
use crate::ast::Program;
use crate::checker_records::checked_graph_record_outputs;
use crate::checker_records::{CheckedOwnerRecordFields, CheckedOwnerRecordOutput, GraphBodyRecords};
use crate::diagnostics::CompileError;
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFieldInfo, RustFunctionSig, RustItemKind, RustItemMetadata, RustParam,
    RustTraitBound, RustTypeInfo, RustTypeShape, RustVisibility,
};

/// How a check reads the provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Sources,
    Interface,
    Package,
}

/// One consumer checked against its provider, with the installed package the check read.
struct Checked {
    consumer: Program,
    checker: TypeChecker,
    errors: Vec<CompileError>,
    _package: Option<tempfile::TempDir>,
}

/// A module whose bodies' records need facts of the provider it imports.
struct Form {
    name: &'static str,
    source: &'static str,
}

/// The provider every case imports, spelled `shapes` in their sources.
const PROVIDER: &str = r#"pub trait Titled:
    def title(self) -> str:
        return "untitled"

@derive(Copy)
pub model Point:
    pub x: int

pub model Label with Titled:
    pub text: str

pub model Row:
    pub point: Point
    pub label: Label
    pub items: list[int]

    pub def measure(self, mut values: list[int]) -> int:
        return len(values)

    pub def total(self, values: list[int]) -> int:
        return len(values)

    pub def fill(self, mut values: list[int]) -> None:
        values.append(1)

pub model Note:
    pub text: str

pub def observe_note(note: Borrowed[Note]) -> int:
    """Return a scalar without transferring the captured note."""
    return 1

pub model Excerpt:
    pub text: Borrowed[str]

pub enum Shape:
    Empty
    Sized(Label, int)

pub enum Tone(str):
    Loud = "loud"
    Quiet = "quiet"

pub class Buffer:
    pub text: str = ""

    pub def write(mut self, value: int) -> None:
        self.text += str(value)

    pub def write(mut self, value: str) -> None:
        self.text += value

pub def measure(mut values: list[int]) -> int:
    return len(values)

pub def fill(mut values: list[int]) -> None:
    values.append(1)

pub def size(text: str) -> int:
    return len(text)

pub def label(text: str) -> Label:
    return Label(text=text)

pub def read(text: str) -> Result[Label, str]:
    if text == "":
        return Err("empty")
    return Ok(Label(text=text))

pub def tone(text: str) -> Tone:
    return Tone.Quiet

pub def buffer() -> Buffer:
    return Buffer()
"#;

const FORMS: &[Form] = &[
    Form {
        name: "a caller-visible argument",
        source: "from shapes import fill\n\ndef use() -> int:\n    mut values = [1]\n    fill(values)\n    return len(values)\n",
    },
    Form {
        name: "a caller-visible method argument",
        source: "from shapes import Row\n\ndef use(row: Row) -> int:\n    mut values = [1]\n    row.fill(values)\n    return len(values)\n",
    },
    Form {
        name: "a temporary argument",
        source: "from shapes import measure\n\ndef use() -> int:\n    return measure([1, 2])\n",
    },
    Form {
        name: "a forwarded parameter",
        source: "from shapes import fill\n\ndef use(mut values: list[int]) -> None:\n    fill(values)\n",
    },
    Form {
        name: "a function reached through a local",
        source: "from shapes import fill\n\ndef use() -> int:\n    selected = fill\n    mut values = [1]\n    selected(values)\n    return len(values)\n",
    },
    Form {
        name: "a loop variable, an element and an immutable binding passed to a callee that only reads them",
        source: "def measure(mut values: list[int]) -> int:\n    return len(values)\n\ndef use(rows: list[list[int]]) -> int:\n    held = [1, 2]\n    mut total = measure(held) + measure(rows[0])\n    for row in rows:\n        total += measure(row)\n    return total\n",
    },
    Form {
        name: "a value read from a field into a new owner",
        source: "from shapes import Row\n\ndef use(row: Borrowed[Row], proof: Owned[int] = 0) -> int:\n    first = row.point\n    return first.x\n",
    },
    Form {
        name: "a question mark on a call result",
        source: "from shapes import Label, label\n\ndef read(value: str) -> Result[Label, str]:\n    return Ok(label(value))\n\ndef use(seed: Borrowed[int], proof: Owned[int] = 0) -> Result[Label, str]:\n    header = [\"family\"]\n    found = read(header[0])?\n    return Ok(found)\n",
    },
    Form {
        name: "a method an adopted trait provides",
        source: "from shapes import Label, Titled, label\n\ndef use(text: str) -> str:\n    return label(text).title()\n",
    },
    Form {
        name: "calls inside a comprehension and inside each other",
        source: "from shapes import size\n\ndef use(texts: list[str]) -> list[int]:\n    return [size(str(size(text))) for text in texts if size(text) > 1]\n",
    },
    Form {
        name: "an ownership type whose module declares another mode's name",
        source: "from shapes import Row\n\nmodel Reference:\n    path: str\n\ndef use(row: Borrowed[Row], proof: Owned[int] = 0) -> int:\n    return row.point.x\n",
    },
    Form {
        name: "a signature with `Rc` of an imported model",
        source: "from rust::std::rc import Rc\nfrom shapes import Label\n\ndef take(label: Option[Rc[Label]]) -> int:\n    return 1\n\ndef use(label: Option[Rc[Label]] = None) -> int:\n    return take(label)\n",
    },
    Form {
        name: "a signature with a renamed `Arc` of the module's own model",
        source: "from rust::std::sync import Arc as Shared\n\nmodel Worker:\n    name: str\n\ndef take(workers: list[Shared[Worker]]) -> int:\n    return len(workers)\n\ndef use(workers: list[Shared[Worker]]) -> int:\n    return take(workers)\n",
    },
    Form {
        name: "a closure a Rust function sends to another thread",
        source: "from rust::demo import start\nfrom shapes import Note, observe_note\n\ndef use(note: Note) -> None:\n    start(() => observe_note(note))\n",
    },
    Form {
        name: "a field of a Rust record inside another",
        source: "from rust::demo import Message\n\ndef take(name: str) -> int:\n    return len(name)\n\ndef use(message: Borrowed[Message], proof: Owned[int] = 0) -> int:\n    held = message.header.name\n    return take(message.header.name) + len(held)\n",
    },
    Form {
        name: "the members an enum with values provides",
        source: "from shapes import Tone\n\ndef use(texts: list[str]) -> list[str]:\n    mut found: list[str] = []\n    mut index = 0\n    while index < len(texts):\n        text = texts[index]\n        match Tone.from_value(text):\n            Some(tone) => found.append(tone.value())\n            None => found.append(Tone.Quiet.value())\n        index += 1\n    return found\n",
    },
    Form {
        name: "a function reached through its module",
        source: "import shapes\n\ndef use(text: str) -> int:\n    return shapes.size(text)\n",
    },
    Form {
        name: "one of a class's overloaded methods",
        source: "from shapes import Buffer\n\ndef use(mut buffer: Buffer) -> int:\n    buffer.write(1)\n    buffer.write(\"one\")\n    return len(buffer.text)\n",
    },
    Form {
        name: "a value a constructor takes from a local that a match reads",
        source: "model Request:\n    name: str\n    rest: list[str]\n\ndef use(texts: list[str]) -> Option[Request]:\n    mut found: Option[str] = None\n    mut rest: list[str] = []\n    mut index = 0\n    while index < len(texts):\n        text = texts[index]\n        if text != \"--\":\n            rest.append(text)\n            index += 1\n            continue\n        found = Some(texts[index + 1])\n        index += 2\n    match found:\n        None => return None\n        Some(name) => return Some(Request(name=name, rest=rest))\n",
    },
    Form {
        name: "a builtin type's method that takes a closure",
        source: "from shapes import Label, read\n\ndef use(seed: Borrowed[int], proof: Owned[int] = 0) -> Result[Label, str]:\n    found = read(\"text\").map_err((reason) => reason + \"!\")?\n    return Ok(found)\n",
    },
    Form {
        name: "a Rust type whose last argument the source leaves out",
        source: "from rust::demo import Held, hold\n\ndef use() -> None:\n    held = hold()\n",
    },
    Form {
        name: "a guarded match on a borrowed value",
        source: "from shapes import Shape\n\ndef use(shape: Borrowed[Shape], limit: int) -> int:\n    match shape:\n        Shape.Sized(label, size) if size > limit => return len(label.text)\n        _ => return 0\n",
    },
];

/// A change of the provider that a body in `source` depends on.
struct Change {
    name: &'static str,
    before: &'static str,
    after: &'static str,
    source: &'static str,
}

const CHANGES: &[Change] = &[
    Change {
        name: "a type captured for a Rust thread stops being sendable",
        before: "pub model Note:\n    pub text: str\n",
        after: "from rust::std::rc import Rc\n\npub model Note:\n    pub text: Rc[str]\n",
        source: "from rust::demo import start\nfrom shapes import Note, observe_note\n\ndef use(note: Note) -> None:\n    start(() => observe_note(note))\n",
    },
    Change {
        name: "a type captured by a named Callable sent to a Rust thread stops being sendable",
        before: "pub model Note:\n    pub text: str\n",
        after: "from rust::std::rc import Rc\n\npub model Note:\n    pub text: Rc[str]\n",
        source: "from rust::demo import start\nfrom shapes import Note, observe_note\n\ndef use(note: Note) -> None:\n    held = () => observe_note(note)\n    start(held)\n",
    },
    Change {
        name: "a type stops being copyable",
        before: "@derive(Copy)\npub model Point:",
        after: "pub model Point:",
        source: "from shapes import Point, Row\n\ndef use(row: Borrowed[Row], proof: Owned[int] = 0) -> Point:\n    return row.point\n",
    },
    Change {
        name: "a type starts holding a borrow",
        before: "pub model Note:\n    pub text: str\n",
        after: "pub model Note:\n    pub text: Borrowed[str]\n",
        source: "from shapes import Note\n\ndef use(note: Note, proof: Owned[int] = 0) -> int:\n    held = () => [note]\n    return len(held())\n",
    },
    Change {
        name: "a type stops holding a borrow",
        before: "pub model Excerpt:\n    pub text: Borrowed[str]\n",
        after: "pub model Excerpt:\n    pub text: str\n",
        source: "from shapes import Excerpt\n\ndef use(excerpt: Excerpt, proof: Owned[int] = 0) -> int:\n    held = () => len(excerpt.text)\n    return held()\n",
    },
    Change {
        name: "a function starts changing an argument in place",
        before: "pub def size(text: str)",
        after: "pub def size(mut text: str)",
        source: "from shapes import size\n\ndef use(text: str) -> int:\n    return size(text)\n",
    },
    Change {
        name: "a function reached through its module starts changing an argument in place",
        before: "pub def size(text: str)",
        after: "pub def size(mut text: str)",
        source: "import shapes\n\ndef use(text: str) -> int:\n    return shapes.size(text)\n",
    },
    Change {
        name: "an overloaded method changes what it takes",
        before: "pub def write(mut self, value: int)",
        after: "pub def write(mut self, value: bool)",
        source: "from shapes import Buffer\n\ndef use(mut buffer: Buffer) -> int:\n    buffer.write(1)\n    return len(buffer.text)\n",
    },
    Change {
        name: "a function stops marking an argument",
        before: "pub def measure(mut values: list[int])",
        after: "pub def measure(values: list[int])",
        source: "from shapes import measure\n\ndef use() -> int:\n    mut values = [1]\n    return measure(values)\n",
    },
    Change {
        name: "a method starts changing an argument in place",
        before: "pub def total(self, values: list[int])",
        after: "pub def total(self, mut values: list[int])",
        source: "from shapes import Row\n\ndef use(row: Row, values: list[int]) -> int:\n    return row.total(values)\n",
    },
    Change {
        name: "a method stops marking an argument",
        before: "pub def measure(self, mut values: list[int])",
        after: "pub def measure(self, values: list[int])",
        source: "from shapes import Row\n\ndef use(row: Row) -> int:\n    mut values = [1]\n    return row.measure(values)\n",
    },
];

/// A body that needs a declaration's signature, and the declaration.
struct SignatureRead {
    name: &'static str,
    source: &'static str,
    declaration: &'static str,
}

/// A graph checks a body again when the signature of a declaration its record names changes. Restoring the record
/// relies on that, so each body has to name what it reached without an import.
const SIGNATURE_READS: &[SignatureRead] = &[
    SignatureRead {
        name: "a function reached through its module",
        source: "import shapes\n\ndef use(text: str) -> None:\n    found = shapes.size(text)\n",
        declaration: "size",
    },
    SignatureRead {
        name: "a method that an adopted trait provides",
        source: "from shapes import Label, Titled, label\n\ndef use(text: str) -> None:\n    found = label(text).title()\n",
        declaration: "title",
    },
    SignatureRead {
        name: "a member that an enum with values provides",
        source: "from shapes import tone\n\ndef use(text: str) -> None:\n    found = tone(text).value()\n",
        declaration: "Tone",
    },
    SignatureRead {
        name: "one of a class's overloaded methods",
        source: "from shapes import buffer\n\ndef use(text: str) -> None:\n    mut held = buffer()\n    held.write(text)\n",
        declaration: "write",
    },
];

/// The Rust items the cases import: `demo::start<F: Fn() -> i64 + Send>(run: F)`, a `demo::Message` whose `header` is
/// a `demo::Header` with a `name`, and `demo::hold() -> demo::Held<i64>` for a `demo::Held<T, A = std::alloc::Global>`.
fn rust_facts() -> BTreeMap<String, RustItemMetadata> {
    let callable = RustTraitBound {
        self_type: "F".into(),
        path: "core::ops::Fn".into(),
        type_arguments: vec!["()".into()],
        associated_type_bindings: vec![RustAssociatedTypeBinding {
            name: "Output".into(),
            value_path: "i64".into(),
        }],
    };
    let sendable = RustTraitBound {
        self_type: "F".into(),
        path: "core::marker::Send".into(),
        type_arguments: Vec::new(),
        associated_type_bindings: Vec::new(),
    };
    let signature = RustFunctionSig {
        receiver_contract: None,
        type_params: vec!["F".into()],
        bounds: vec![callable, sendable],
        params: vec![RustParam {
            name: Some("run".into()),
            type_display: "F".into(),
        }],
        return_type: "()".into(),
        is_async: false,
        is_unsafe: false,
    };
    let hold = RustFunctionSig {
        receiver_contract: None,
        type_params: Vec::new(),
        bounds: Vec::new(),
        params: Vec::new(),
        return_type: "demo::Held<i64>".into(),
        is_async: false,
        is_unsafe: false,
    };
    let record = |field: &str, ty: &str, shape| {
        RustItemKind::Type(RustTypeInfo {
            fields: vec![RustFieldInfo {
                name: field.into(),
                type_display: ty.into(),
                type_shape: shape,
            }],
            ..RustTypeInfo::default()
        })
    };
    let header = RustTypeShape::RustPath {
        path: "demo::Header".into(),
        args: Vec::new(),
    };
    let held = RustItemKind::Type(RustTypeInfo {
        type_params: vec!["T".into(), "A".into()],
        type_param_defaults: vec![None, Some("std::alloc::Global".into())],
        ..RustTypeInfo::default()
    });
    [
        ("demo::start", RustItemKind::Function(signature)),
        ("demo::hold", RustItemKind::Function(hold)),
        ("demo::Message", record("header", "demo::Header", header)),
        ("demo::Header", record("name", "String", RustTypeShape::Str)),
        ("demo::Held", held),
        ("std::alloc::Global", RustItemKind::Type(RustTypeInfo::default())),
    ]
    .into_iter()
    .map(|(path, kind)| {
        let item = RustItemMetadata {
            canonical_path: path.into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind,
        };
        (path.to_owned(), item)
    })
    .collect()
}

/// Check `source` against `provider`, restoring `records` for the bodies they name.
fn checked(
    source: &str,
    provider: &str,
    route: Route,
    records: GraphBodyRecords,
) -> Result<Checked, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.set_graph_body_records(records);
    if route == Route::Package {
        let source = source.replace("from shapes import", "from pub::provider import");
        let consumer = program(&source.replace("import shapes\n", "import pub::provider as shapes\n"))?;
        let (mut loaves, package, _) = installed_provider("demo/provider", provider)?;
        let index = Arc::get_mut(&mut loaves).ok_or("the provider's index has another owner")?;
        index.add_rust_facts(&BTreeSet::new(), rust_facts());
        checker.set_loaves(loaves);
        let errors = checker.check_test_program(&consumer).err().unwrap_or_default();
        return Ok(Checked {
            consumer,
            checker,
            errors,
            _package: Some(package),
        });
    }

    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(&BTreeSet::new(), rust_facts());
    checker.set_loaves(Arc::new(loaves));
    let (consumer, provider) = (program(source)?, program(provider)?);
    let module_path = vec!["shapes".to_owned()];
    checker.register_dependency_module_path_segments("shapes", module_path.clone());
    if route == Route::Interface {
        let mut module = TypeChecker::new();
        module.set_current_module_path(Some(module_path.clone()));
        module.register_dependency_module_path_segments("shapes", module_path);
        module
            .check_test_program(&provider)
            .map_err(|errors| format!("the provider is refused: {errors:?}"))?;
        let exported = Arc::from(crate::module::exported_symbols(&provider));
        checker.select_dependency_interfaces(vec![
            module.seal_current_module_dependency_interface("shapes", &provider, exported, true),
        ]);
    }
    let result = checker.check_test_program_with_imports(&consumer, &[("shapes", &provider)]);
    Ok(Checked {
        consumer,
        checker,
        errors: result.err().unwrap_or_default(),
        _package: None,
    })
}

/// The records of every body the check checked or restored, refusing a body that has none.
fn records(checked: &Checked) -> Result<Vec<CheckedOwnerRecordFields>, String> {
    checked_graph_record_outputs(&checked.consumer, &checked.checker, &["main".into()])
        .map_err(|error| format!("{error:?}"))?
        .into_iter()
        .map(|output| match output {
            CheckedOwnerRecordOutput::Value(owner) => Ok(owner),
            CheckedOwnerRecordOutput::Fallback(owner) => Err(format!("{} fell back: {}", owner.name, owner.reason)),
        })
        .collect()
}

/// Publish the bodies of `source` as a build does, so that a later check can restore them.
fn published(source: &str, route: Route) -> Result<GraphBodyRecords, Box<dyn std::error::Error>> {
    let checked = checked(source, PROVIDER, route, GraphBodyRecords::default())?;
    if !checked.errors.is_empty() {
        return Err(format!("the first check refuses the source: {:?}", checked.errors).into());
    }
    let owners = records(&checked)?
        .into_iter()
        .map(selected_graph_record)
        .collect::<Result<_, _>>()?;
    Ok(GraphBodyRecords::new(owners)?)
}

/// Require a check that restored bodies to answer exactly as one that restored none, and return how many bodies it
/// checked again.
fn rechecked(
    source: &str,
    provider: &str,
    route: Route,
    records: GraphBodyRecords,
) -> Result<usize, Box<dyn std::error::Error>> {
    let warm = checked(source, provider, route, records)?;
    let cold = checked(source, provider, route, GraphBodyRecords::default())?;
    if warm.errors != cold.errors {
        return Err(format!("restored: {:?}\nfresh: {:?}", warm.errors, cold.errors).into());
    }
    let snapshot = |checked: &Checked| {
        checked
            .checker
            .type_info()
            .semantic_fact_store(&["main".into()])
            .render_snapshot()
    };
    if snapshot(&warm) != snapshot(&cold) {
        return Err("a restored body has other facts than a fresh check".into());
    }
    if cold.errors.is_empty() {
        let rows = |checked: &Checked| -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
            let mut rows = BTreeSet::new();
            for owner in self::records(checked)? {
                let families = [&owner.local, &owner.final_value];
                let fields = families.iter().flat_map(|family| &family.rows);
                rows.extend(fields.filter(|row| row[0] != "header").map(|row| row.join(" ")));
                let reflections = families.iter().flat_map(|family| &family.reflections);
                rows.extend(reflections.map(|reflection| format!("{reflection:?}")));
                rows.extend(owner.dependency_reads.iter().map(|read| format!("{read:?}")));
            }
            Ok(rows)
        };
        let (restored, fresh) = (rows(&warm)?, rows(&cold)?);
        if restored != fresh {
            let only = |left: &BTreeSet<String>, right| left.difference(right).cloned().collect::<Vec<_>>();
            let (extra, missing) = (only(&restored, &fresh), only(&fresh, &restored));
            return Err(format!("only in the restored records: {extra:?}\nonly in fresh ones: {missing:?}").into());
        }
    }
    let work = warm.checker.check_work();
    Ok(work.function_bodies + work.method_bodies)
}

/// Run one case on every route, naming the case and the route of a failure.
fn each_route(name: &str, case: impl Fn(Route) -> Result<(), Box<dyn std::error::Error>>) -> Vec<String> {
    [Route::Sources, Route::Interface, Route::Package]
        .into_iter()
        .filter_map(|route| case(route).err().map(|error| format!("{name} ({route:?}): {error}")))
        .collect()
}

/// An edit that only moves declarations checks no body again.
#[test]
fn bodies_restore_after_an_unrelated_edit() {
    let failures = FORMS.iter().flat_map(|form| {
        each_route(form.name, |route| {
            let selected = published(form.source, route)?;
            let provider = format!("# Move every declaration by one line.\n{PROVIDER}");
            let source = format!("# Move every body by one line.\n{}", form.source);
            match rechecked(&source, &provider, route, selected)? {
                0 => Ok(()),
                bodies => Err(format!("checked {bodies} bodies again").into()),
            }
        })
    });
    let failures = failures.collect::<Vec<_>>();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A body whose provider declaration changed is checked again, and gets the errors and facts of a fresh check.
#[test]
fn bodies_are_checked_again_after_a_change_they_depend_on() {
    let failures = CHANGES.iter().flat_map(|change| {
        each_route(change.name, |route| {
            let selected = published(change.source, route)?;
            let changed = PROVIDER.replacen(change.before, change.after, 1);
            if changed == PROVIDER {
                return Err("the change names no provider source".into());
            }
            match rechecked(change.source, &changed, route, selected)? {
                0 => Err("the body was restored".into()),
                _ => Ok(()),
            }
        })
    });
    let failures = failures.collect::<Vec<_>>();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A record names every declaration whose signature its body needs, also when a check restored the body.
#[test]
fn records_name_the_declarations_whose_signatures_they_need() {
    let failures = SIGNATURE_READS.iter().flat_map(|read| {
        each_route(read.name, |route| {
            let selected = published(read.source, route)?;
            let restored = checked(read.source, PROVIDER, route, selected)?;
            assert_eq!(restored.checker.check_work().function_bodies, 0);
            for checked in [
                &checked(read.source, PROVIDER, route, GraphBodyRecords::default())?,
                &restored,
            ] {
                let reads = records(checked)?.into_iter().flat_map(|owner| owner.dependency_reads);
                let names = reads.map(|read| read.declaration_name).collect::<BTreeSet<_>>();
                if !names.contains(read.declaration) {
                    return Err(format!("the record names only {names:?}").into());
                }
            }
            Ok(())
        })
    });
    let failures = failures.collect::<Vec<_>>();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The names a module declares decide which ownership types its bodies can spell, so a body is checked again when its
/// module starts declaring one of those names.
#[test]
fn a_body_is_checked_again_when_its_module_declares_an_ownership_name() {
    let source = "from shapes import Row\n\ndef use(row: Borrowed[Row], proof: Owned[int] = 0) -> int:\n    return row.point.x\n";
    let failures = each_route("a new declaration", |route| {
        let selected = published(source, route)?;
        let changed = format!("{source}\nmodel Reference:\n    path: str\n");
        match rechecked(&changed, PROVIDER, route, selected)? {
            0 => Err("the body was restored".into()),
            _ => Ok(()),
        }
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
