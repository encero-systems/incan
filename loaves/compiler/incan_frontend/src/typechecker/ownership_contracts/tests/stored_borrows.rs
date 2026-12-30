//! A nominal declaration answers what it stores, private declarations included, for every module that reads it.

use std::sync::Arc;

use super::one_type::{consumer_checkers, error_codes, parsed};
use crate::symbols::ResolvedType;
use crate::typechecker::{CheckedNamespaceInterface, TypeChecker};

/// Check `consumer` against the interface restored from the record of its dependency `views`.
fn restored_consumer(provider: &str, consumer: &str) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let provider = parsed(provider)?;
    let path = vec!["views".to_string()];
    let mut declaring = TypeChecker::default();
    declaring.set_current_module_path(Some(path.clone()));
    declaring
        .check_test_program(&provider)
        .map_err(|errors| format!("{errors:?}"))?;
    let recorded = CheckedNamespaceInterface::from_checked("views", &path, &provider, &declaring)?
        .ok_or("the provider published no namespace")?;
    let restored = CheckedNamespaceInterface::from_wire_value(recorded.wire_value()?)?.installable()?;
    let mut checker = TypeChecker::default();
    checker.register_dependency_module_path_segments("views", path);
    checker.select_dependency_interfaces(vec![restored]);
    if let Err(errors) = checker.check_test_program_with_imports(&parsed(consumer)?, &[("views", &provider)]) {
        checker.errors = errors;
    }
    Ok(checker)
}

/// Whether a type holds a borrow is a fact of its declaration, private storage included. A module that can't resolve a
/// private stored type, or that gets a private type from a signature, sees what a caller in the declaring module sees.
#[test]
fn private_storage_decides_a_loan_in_every_module() -> Result<(), Box<dyn std::error::Error>> {
    let provider = |storage: &str| {
        format!(
            r#"{storage}

pub class Reader:
    pub text: str

pub model Backing:
    pub length: int
    source: Source

    @staticmethod
    pub def of(reader: Borrowed[Reader]) -> Backing{{from}}:
        return Backing(length=1, source={{made}})

pub model Outer:
    pub inner: Backing

pub def opened(reader: Borrowed[Reader]) -> Backing{{from}}:
    return Backing.of(reader)

pub def raw(reader: Borrowed[Reader]) -> Source{{from}}:
    return {{made}}

pub def wrapped(reader: Borrowed[Reader]) -> Outer{{from}}:
    return Outer(inner=Backing.of(reader))

pub def size(value: Borrowed[Backing]) -> int:
    return value.length

pub def raw_size(value: Borrowed[Source]) -> int:
    return 1

pub def outer_size(value: Borrowed[Outer]) -> int:
    return value.inner.length

pub def consume(reader: Owned[Reader]) -> int:
    return len(reader.text)
"#
        )
    };
    let owned = |storage: &str, made: &str| provider(storage).replace("{from}", "").replace("{made}", made);
    let view = |storage: &str, made: &str| {
        provider(storage)
            .replace("{from}", " from reader")
            .replace("{made}", made)
    };
    let moved_while_borrowed = [Some("INCAN-T0126"), Some("INCAN-T0126")];
    let providers: [(&str, String, &[Option<&str>]); 4] = [
        (
            "an owned payload",
            owned("enum Source:\n    Of(str)\n    Empty", "Source.Of(reader.text)"),
            &[],
        ),
        (
            "a view payload",
            view("enum Source:\n    Of(Borrowed[Reader])\n    Empty", "Source.Of(reader)"),
            &moved_while_borrowed,
        ),
        (
            "a view behind a private type alias",
            view(
                "class View:\n    pub reader: Borrowed[Reader]\n\ntype Source = View",
                "View(reader=reader)",
            ),
            &moved_while_borrowed,
        ),
        (
            "an owned payload of a private generic type",
            owned(
                "model Box[T]:\n    pub value: T\n\ntype Source = Box[str]",
                "Box(value=reader.text)",
            ),
            &[],
        ),
    ];
    for (name, provider, expected) in providers {
        for (made, used) in [("opened", "size"), ("raw", "raw_size"), ("wrapped", "outer_size")] {
            let caller = format!(
                "def main() -> int:\n    reader = Reader(text=\"a\")\n    kept = {made}(reader)\n    gone = consume(reader)\n    return gone + {used}(kept)\n"
            );
            let mut declaring = TypeChecker::default();
            if let Err(errors) = declaring.check_test_program(&parsed(&format!("{provider}\n{caller}"))?) {
                declaring.errors = errors;
            }
            assert_eq!(
                error_codes(&declaring),
                expected,
                "{name}, {made}: {:?}",
                declaring.errors
            );
            let consumer = format!("from views import Reader, {made}, {used}, consume\n\n{caller}");
            let mut checkers = consumer_checkers(&provider, &consumer)?;
            checkers.push(("restored", restored_consumer(&provider, &consumer)?));
            for (route, checker) in checkers {
                assert_eq!(
                    error_codes(&checker),
                    expected,
                    "{name}, {made}: {route}: {:?}",
                    checker.errors
                );
            }
        }
    }
    held_values_keep_their_source_loans()?;
    holders_that_outlive_the_body_keep_no_local_loan()?;
    constructions_copy_borrowed_values_alike()?;
    captured_values_keep_their_loans()?;
    awaited_values_keep_their_loans()?;
    receiver_access_does_not_store_its_own_loan()?;
    fluent_receiver_keeps_its_access_without_storing_it()?;
    borrowed_constructor_fields_retain_their_source()?;
    Ok(())
}

/// Carriers, nominal fields, stores and copied holders retain a loan only until their value's last use.
fn held_values_keep_their_source_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = |borrowed: bool| {
        let (field, from, made) = if borrowed {
            ("Borrowed[Reader]", " from reader", "reader")
        } else {
            ("str", "", "reader.text")
        };
        format!(
            "pub class Reader:\n    pub text: str\n\npub class View:\n    pub reader: {field}\n\npub model Kept:\n    pub view: View\n\npub enum Chosen:\n    Of(View)\n    Empty\n\npub type Wrapped = newtype View\n\npub def select(reader: Borrowed[Reader]) -> View{from}:\n    return View(reader={made})\n\npub def consume(reader: Owned[Reader]) -> int:\n    return len(reader.text)\n"
        )
    };
    let holders = [
        ("kept = Some(selection)", "Option[View]"),
        ("kept = Some(select(reader))", "Option[View]"),
        ("kept: Result[View, str] = Ok(selection)", "Result[View, str]"),
        ("kept: Result[str, View] = Err(selection)", "Result[str, View]"),
        ("kept = (selection, 1)", "tuple[View, int]"),
        ("kept = [select(reader)]", "list[View]"),
        ("kept = [selection for index in range(1)]", "list[View]"),
        ("kept = {index: selection for index in range(1)}", "dict[int, View]"),
        ("kept = Kept(view=selection)", "Kept"),
        ("kept = Chosen.Of(select(reader))", "Chosen"),
        ("kept = Wrapped(selection)", "Wrapped"),
        ("mut kept: list[View] = []\n    kept.append(selection)", "list[View]"),
        (
            "mut kept: Option[View] = None\n    kept = Some(selection)",
            "Option[View]",
        ),
        ("first = Some(selection)\n    kept = first", "Option[View]"),
        ("mut kept = Some(selection)\n    kept = kept", "Option[View]"),
        ("mut first = Some(selection)\n    first = kept = first", "Option[View]"),
        ("kept, count = (selection, 1)", "View"),
        ("first = (selection, 1)\n    kept, count = first", "View"),
        ("first = kept = Some(selection)", "Option[View]"),
        ("mut kept: list[View] = []\n    kept += [selection]", "list[View]"),
        ("mut kept: list[View] = []\n    kept += [select(reader)]", "list[View]"),
        ("mut kept: list[View] = []\n    kept.extend([selection])", "list[View]"),
        (
            "mut kept: list[View] = []\n    kept.append(select(reader))\n    kept[0] = selection",
            "list[View]",
        ),
        (
            "mut kept: dict[int, View] = {}\n    kept[0] = selection",
            "dict[int, View]",
        ),
        ("kept = {0: selection}", "dict[int, View]"),
        (
            "views = [selection]\n    mut kept: list[View] = []\n    for view in views:\n        kept.append(view)",
            "list[View]",
        ),
        (
            "mut kept: list[View] = []\n    for view in [select(reader)]:\n        kept.append(view)",
            "list[View]",
        ),
    ];
    for borrowed in [true, false] {
        let provider = source(borrowed);
        for (make, ty) in holders {
            for move_first in [true, false] {
                let body = if move_first {
                    "gone = consume(reader)\n    return gone + holds(kept)"
                } else {
                    "seen = holds(kept)\n    return seen + consume(reader)"
                };
                let consumer = format!(
                    "from views import Reader, View, Kept, Chosen, Wrapped, select, consume\n\ndef holds(value: Borrowed[{ty}]) -> int:\n    return 1\n\ndef width(value: Borrowed[View]) -> int:\n    return 1\n\ndef main() -> int:\n    reader = Reader(text=\"a\")\n    selection = select(reader)\n    {make}\n    {body}\n"
                );
                for (route, checker) in consumer_checkers(&provider, &consumer)? {
                    assert!(
                        checker
                            .errors
                            .iter()
                            .all(|error| error.stable_code() == Some("INCAN-T0126")),
                        "{route}: {consumer}: {:?}",
                        checker.errors
                    );
                    assert_eq!(
                        !checker.errors.is_empty(),
                        borrowed && move_first,
                        "{route}: {consumer}: {:?}",
                        checker.errors
                    );
                }
            }
        }
    }
    Ok(())
}

/// A writable parameter, a `mut self` receiver and a static outlive the body, so a loan they still hold at return
/// would outlive its source. A local holder ends with the body, and a value that owns what it holds is no loan.
fn holders_that_outlive_the_body_keep_no_local_loan() -> Result<(), Box<dyn std::error::Error>> {
    let provider = |borrowed: bool| {
        let (field, from, made) = if borrowed {
            ("Borrowed[Reader]", " from reader", "reader")
        } else {
            ("str", "", "reader.text")
        };
        format!(
            "pub class Reader:\n    pub text: str\n\npub class View:\n    pub reader: {field}\n\npub def select(reader: Borrowed[Reader]) -> View{from}:\n    return View(reader={made})\n"
        )
    };
    let bodies = [
        (
            "a mutable parameter",
            "def fill(mut out: list[View]) -> None:\n    reader = Reader(text=\"a\")\n    out.append(select(reader))\n",
            Some("INCAN-T0126"),
        ),
        (
            "a mutable receiver",
            "class Bag:\n    pub views: list[View]\n\n    def fill(mut self) -> None:\n        reader = Reader(text=\"a\")\n        self.views.append(select(reader))\n",
            Some("INCAN-T0126"),
        ),
        (
            "a mutable parameter given another parameter's loan",
            "def fill(mut out: list[View], reader: Borrowed[Reader]) -> None:\n    out.append(select(reader))\n",
            Some("INCAN-T0126"),
        ),
        (
            "a static",
            "static KEPT: list[View] = []\n\ndef fill() -> None:\n    reader = Reader(text=\"a\")\n    KEPT.append(select(reader))\n",
            // A loan-holding store into a static is not a checked source place yet, so it is refused before any loan
            // is held.
            Some("INCAN-T0123"),
        ),
        (
            "an owned mutable parameter",
            "def fill(mut out: Owned[list[View]]) -> int:\n    reader = Reader(text=\"a\")\n    out.append(select(reader))\n    return len(out)\n",
            None,
        ),
        (
            "a local holder",
            "def count() -> int:\n    reader = Reader(text=\"a\")\n    mut kept: list[View] = []\n    kept.append(select(reader))\n    return len(kept)\n",
            None,
        ),
    ];
    for borrowed in [true, false] {
        let provider = provider(borrowed);
        for (name, body, refusal) in bodies {
            let consumer = format!("from views import Reader, View, select\n\n{body}");
            for (route, checker) in consumer_checkers(&provider, &consumer)? {
                let expected = refusal.filter(|_| borrowed).map(Some).into_iter().collect::<Vec<_>>();
                assert_eq!(
                    error_codes(&checker),
                    expected,
                    "{name}, borrowed {borrowed}, {route}: {:?}",
                    checker.errors
                );
            }
        }
    }
    Ok(())
}

/// A Callable that captures a loan-holding value keeps that value's loans until the Callable's last use. Storing a
/// capturing Callable elsewhere is refused by source analysis before any store.
fn captured_values_keep_their_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = |make: &str, body: &str| {
        format!(
            "class Reader:\n    pub text: str\n\nclass View:\n    pub reader: Borrowed[Reader]\n\ndef select(reader: Borrowed[Reader]) -> View from reader:\n    return View(reader=reader)\n\ndef consume(reader: Owned[Reader]) -> int:\n    return len(reader.text)\n\ndef width(value: Borrowed[View]) -> int:\n    return 1\n\ndef main() -> int:\n    reader = Reader(text=\"a\")\n    selection = select(reader)\n    {make}\n    {body}\n"
        )
    };
    for (make, used) in [
        ("kept = () => width(selection)", "kept()"),
        ("kept = () => width(selection) + 1", "kept()"),
    ] {
        for (body, refused) in [
            (format!("gone = consume(reader)\n    return gone + {used}"), true),
            (format!("seen = {used}\n    return seen + consume(reader)"), false),
        ] {
            let checker = super::checked(&source(make, &body))?;
            let codes = error_codes(&checker);
            assert!(
                codes.iter().all(|code| *code == Some("INCAN-T0126")) && codes.is_empty() != refused,
                "{make}, {body}: {:?}",
                checker.errors
            );
        }
    }
    Ok(())
}

/// An awaited result that holds a loan is stored with that loan, as the call's own result would be.
fn awaited_values_keep_their_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = |body: &str| {
        format!(
            "class Reader:\n    pub text: str\n\nclass View:\n    pub reader: Borrowed[Reader]\n\nasync def fetch(reader: Borrowed[Reader]) -> View from reader:\n    return View(reader=reader)\n\ndef consume(reader: Owned[Reader]) -> int:\n    return len(reader.text)\n\nasync def main() -> int:\n    reader = Reader(text=\"a\")\n    mut kept: list[View] = []\n    kept.append(await fetch(reader))\n    {body}\n"
        )
    };
    for (body, refused) in [
        ("gone = consume(reader)\n    return gone + len(kept)", true),
        ("seen = len(kept)\n    return seen + consume(reader)", false),
    ] {
        let checker = super::checked(&source(body))?;
        let codes = error_codes(&checker);
        assert!(
            codes.iter().all(|code| *code == Some("INCAN-T0126")) && codes.is_empty() != refused,
            "{body}: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// Every construction that takes a value stores a borrowed input by one rule (RFC 164): the new value receives a
/// copy, the input stays the caller's, and a later use of the input is accepted. An exclusive borrow, an `Owned`
/// parameter and a type without a copy never receive that implicit copy.
fn constructions_copy_borrowed_values_alike() -> Result<(), Box<dyn std::error::Error>> {
    let forms = [
        ("[record]", "list[Record]"),
        ("(record, 1)", "tuple[Record, int]"),
        ("Some(record)", "Option[Record]"),
        ("Ok(record)", "Result[Record, str]"),
        ("Err(record)", "Result[str, Record]"),
        ("{1: record}", "dict[int, Record]"),
        ("Holder(record=record)", "Holder"),
        ("Held.Of(record)", "Held"),
    ];
    let source = |input: &str, made: &str, ty: &str| {
        format!(
            "class Record:\n    pub value: str\n\nmodel Holder:\n    pub record: Record\n\nenum Held:\n    Of(Record)\n\ndef keep({input}, proof: Owned[int] = 0) -> {ty}:\n    return {made}\n\ndef main() -> int:\n    mut record = Record(value=\"a\")\n    kept = keep(record)\n    return len(record.value)\n"
        )
    };
    for (made, ty) in forms {
        for (input, copied) in [
            ("record: Borrowed[Record]", true),
            ("mut record: BorrowedMut[Record]", false),
        ] {
            let mut checker = TypeChecker::default();
            if let Err(errors) = checker.check_test_program(&parsed(&source(input, made, ty))?) {
                checker.errors = errors;
            }
            assert_eq!(
                checker.errors.is_empty(),
                copied,
                "{made}, {input}: {:?}",
                checker.errors
            );
            // The refusal says what to write instead.
            assert!(
                copied
                    || checker
                        .errors
                        .iter()
                        .any(|error| format!("{error:?}").contains("`.clone()`")),
                "{made}, {input}: {:?}",
                checker.errors
            );
        }
    }
    // A list of returned exclusive views stores the views themselves, never an independent copy.
    let views = "class Entry:\n    pub key: str\n\ndef edit_key(mut entry: BorrowedMut[Entry]) -> Reference[str] from entry.key:\n    return entry.key\n\ndef keys(mut entry: BorrowedMut[Entry]) -> int:\n    mut keys = [edit_key(entry)]\n    return len(keys)\n";
    let mut checker = TypeChecker::default();
    if let Err(errors) = checker.check_test_program(&parsed(views)?) {
        checker.errors = errors;
    }
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}

/// A type is answered for once its module's forward references name their declarations: a view type declared further
/// down counts, stored directly or behind another type, in the declaring module and in a module that reads it.
#[test]
fn a_view_type_declared_later_counts_as_a_loan() -> Result<(), Box<dyn std::error::Error>> {
    let holders = ["Wrapped", "Kept", "Held", "Chosen", "Parent", "Outer"];
    let source = |field: &str| {
        format!(
            r#"pub type Wrapped = newtype View

pub model Kept:
    view: View

pub class Held:
    view: View

pub enum Chosen:
    Of(View)
    Empty

pub class Parent extends Base:
    pub size: int

pub model Outer:
    pub kept: Kept

pub class Base:
    view: View

pub class View:
    pub reader: {field}

pub class Reader:
    pub text: str
"#
        )
    };
    let consumer = "from views import Wrapped, Kept, Held, Chosen, Parent, Outer\n\ndef main() -> int:\n    return 1\n";
    for (field, expected) in [("Borrowed[Reader]", true), ("Reader", false)] {
        let provider = source(field);
        let mut declaring = TypeChecker::default();
        declaring
            .check_test_program(&parsed(&provider)?)
            .map_err(|errors| format!("{field}: {errors:?}"))?;
        let mut checkers = vec![("declaring", declaring)];
        checkers.extend(consumer_checkers(&provider, consumer)?);
        checkers.push(("restored", restored_consumer(&provider, consumer)?));
        for (route, checker) in checkers {
            assert!(checker.errors.is_empty(), "{field}, {route}: {:?}", checker.errors);
            for name in holders {
                assert_eq!(
                    checker.type_holds_borrow(&ResolvedType::Named(name.to_string())),
                    expected,
                    "{field}, {route}: {name}"
                );
            }
        }
    }
    Ok(())
}

/// Modules that import each other are collected before one of them is checked. A private type there keeps its loan too,
/// whichever module is collected first.
#[test]
fn an_import_cycle_keeps_the_loans_of_its_private_types() -> Result<(), Box<dyn std::error::Error>> {
    let views = "from peer import Reader, View, bump\n\nenum Source:\n    Of(View)\n\npub model Backing:\n    pub length: int\n    source: Source\n\n    @staticmethod\n    pub def of(reader: Borrowed[Reader]) -> Backing{from}:\n        return Backing(length=bump(1), source=Source.Of(View({made})))\n\npub def opened(reader: Borrowed[Reader]) -> Backing{from}:\n    return Backing.of(reader)\n\npub def size(value: Borrowed[Backing]) -> int:\n    return value.length\n";
    let peer = "from views import Backing\n\npub class Reader:\n    pub text: str\n\npub class View:\n    pub {field}\n\npub def bump(value: int) -> int:\n    return value + 1\n\npub def twice(value: Borrowed[Backing]) -> int:\n    return value.length * 2\n\npub def consume(reader: Owned[Reader]) -> int:\n    return len(reader.text)\n";
    let caller = parsed(
        "from peer import Reader, consume\nfrom views import opened, size\n\ndef main() -> int:\n    reader = Reader(text=\"a\")\n    kept = opened(reader)\n    gone = consume(reader)\n    return gone + size(kept)\n",
    )?;
    let moved_while_borrowed = [Some("INCAN-T0126"), Some("INCAN-T0126")];
    let cases: [(&str, [&str; 3], &[Option<&str>]); 2] = [
        ("an owned payload", ["", "text=reader.text", "text: str"], &[]),
        (
            "a view payload",
            [" from reader", "reader=reader", "reader: Borrowed[Reader]"],
            &moved_while_borrowed,
        ),
    ];
    for (name, [from, made, field], expected) in cases {
        let views = parsed(&views.replace("{from}", from).replace("{made}", made))?;
        let peer = parsed(&peer.replace("{field}", field))?;
        for modules in [
            [("views", &views), ("peer", &peer)],
            [("peer", &peer), ("views", &views)],
        ] {
            let configured = || {
                let mut checker = TypeChecker::default();
                for (module, _) in modules {
                    checker.register_dependency_module_path_segments(module, vec![module.to_string()]);
                }
                checker
            };
            let component =
                modules.map(|(module, program)| (module, program, Arc::from(crate::module::exported_symbols(program))));
            let interfaces = configured().build_dependency_interface_component(&component, &modules, true);
            let mut checker = configured();
            checker.select_dependency_interfaces(interfaces);
            if let Err(errors) = checker.check_test_program_with_imports(&caller, &modules) {
                checker.errors = errors;
            }
            assert_eq!(
                error_codes(&checker),
                expected,
                "{name}, {} first: {:?}",
                modules[0].0,
                checker.errors
            );
        }
    }
    callback_cycles_classify_their_stored_fields()?;
    Ok(())
}

/// A native container keeps private names by identity, while a Callable signature only names its inputs and result.
/// Both module collection orders and a sealed component must retain the private layout and any real stored loan.
fn callback_cycles_classify_their_stored_fields() -> Result<(), Box<dyn std::error::Error>> {
    let layouts = [
        ("RefCell[Option[Frame]]", ""),
        ("RefCell[list[Frame]]", ""),
        ("list[Frame]", ""),
        ("Option[Frame]", ""),
        (
            "RefCell[Option[Frame]]",
            "    pub second: Callable[(Value) -> Option[Value]]\n",
        ),
    ];
    for (layout, second) in layouts {
        for (field, expected) in [("str", &[][..]), ("Borrowed[Reader]", &[Some("INCAN-T0124")][..])] {
            let views = parsed(&format!(
                "from rust::std::cell import RefCell\nfrom peer import PendingSource\n\nmodel Frame:\n    source: PendingSource\n\npub model Value:\n    prepared: {layout}\n"
            ))?;
            let peer = parsed(&format!(
                "from views import Value\n\npub class Reader:\n    pub text: str\n\npub model PendingSource:\n    pub reader: {field}\n    pub callback: Callable[(Value) -> None]\n{second}"
            ))?;
            let caller =
                parsed("from views import Value\n\ndef independent(value: Value) -> Value:\n    return value\n")?;
            for modules in [
                [("views", &views), ("peer", &peer)],
                [("peer", &peer), ("views", &views)],
            ] {
                let configured = || {
                    let mut checker = TypeChecker::default();
                    for (module, _) in modules {
                        checker.register_dependency_module_path_segments(module, vec![module.to_string()]);
                    }
                    checker
                };
                let component = modules
                    .map(|(module, program)| (module, program, Arc::from(crate::module::exported_symbols(program))));
                let interfaces = configured().build_dependency_interface_component(&component, &modules, true);
                for sealed in [false, true] {
                    let mut checker = configured();
                    if sealed {
                        checker.select_dependency_interfaces(interfaces.iter().map(Arc::clone).collect());
                    }
                    if let Err(errors) = checker.check_test_program_with_imports(&caller, &modules) {
                        checker.errors = errors;
                    }
                    assert_eq!(
                        error_codes(&checker),
                        expected,
                        "{layout}, {field}, second={second:?}, {} first, sealed={sealed}: {:?}",
                        modules[0].0,
                        checker.errors
                    );
                }
            }
        }
    }
    Ok(())
}

/// Reborrowing the receiver of an iterator-style method stores no new value in that receiver.
fn receiver_access_does_not_store_its_own_loan() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"class Reader:
    pub text: str

class View:
    reader: Borrowed[Reader]

    pub def poll(mut self) -> int:
        return len(self.reader.text)

class Cursor:
    current: Option[View]

    pub def poll(mut self) -> int:
        match self.current.as_mut():
            Some(value) => value.poll()
            None => return 0
        self.current = None
        return 1
"#;
    TypeChecker::default()
        .check_test_program(&parsed(source)?)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
}

/// Returning the receiver continues its access; invoking another method must not store that access in the receiver.
fn fluent_receiver_keeps_its_access_without_storing_it() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"class Reader:
    pub text: str

class View:
    pub reader: Borrowed[Reader]

    pub def next(mut self) -> Reference[Self] from self:
        return self

    pub def width(self) -> int:
        return len(self.reader.text)

class Outer:
    pub view: View

    pub def next(mut self) -> Reference[View] from self.view:
        return self.view

def next_view(mut view: BorrowedMut[View]) -> Reference[View] from view:
    return view

def main(mut view: View) -> int:
    CHAIN
    return view.width()
"#;
    for chain in [
        "view.next().next().next()",
        "next_view(view.next()).next()",
        "next_view(next_view(view)).next()",
    ] {
        TypeChecker::default()
            .check_test_program(&parsed(&source.replace("CHAIN", chain))?)
            .map_err(|errors| format!("{chain}: {errors:?}"))?;
    }
    let projected = source.replace(
        "def main(mut view: View) -> int:\n    CHAIN\n    return view.width()",
        "def main(mut outer: Outer) -> int:\n    outer.next().next().next()\n    return outer.view.width()",
    );
    TypeChecker::default()
        .check_test_program(&parsed(&projected)?)
        .map_err(|errors| format!("projected: {errors:?}"))?;
    Ok(())
}

/// A constructor stores the borrow named by its field, even when the input owns the referent.
fn borrowed_constructor_fields_retain_their_source() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"class Reader:
    pub text: str

class View:
    pub reader: Borrowed[Reader]

    pub def width(self) -> int:
        return len(self.reader.text)

def take(reader: Owned[Reader]) -> int:
    return len(reader.text)

def main() -> int:
    reader = Reader(text="a")
    view = View(reader=reader)
    USES
"#;
    for (uses, refused) in [
        ("return view.width() + take(reader)", false),
        ("gone = take(reader)\n    return gone + view.width()", true),
    ] {
        let mut checker = TypeChecker::default();
        let result = checker.check_test_program(&parsed(&source.replace("USES", uses))?);
        match (result, refused) {
            (Ok(_), false) => {}
            (Err(errors), true) if errors.iter().all(|error| error.stable_code() == Some("INCAN-T0126")) => {}
            (result, _) => return Err(format!("{uses}: {result:?}").into()),
        }
    }
    Ok(())
}

/// A call stores its other inputs' loans only into a writable input whose storage can keep one. An explicit
/// `BorrowedMut[Cache]` is judged by its `Cache`: a view of a parameter's field passed beside it is accepted, as the
/// same field passed in place is. A writable list of views still refuses a loan of a local.
#[test]
fn a_writable_borrow_receives_a_loan_only_where_its_referent_can_keep_one() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = r#"model Cutoff:
    pub active: bool


model Readers:
    pub cutoff: Cutoff


model Cache:
    pub hits: int


def select(mut cache: BorrowedMut[Cache], cutoff: Cutoff = Cutoff(active=false)) -> int:
    cache.hits += 1
    if cutoff.active:
        return 1
    return 0


class Reader:
    pub text: str


class View:
    pub reader: Borrowed[Reader]


def view_of(reader: Borrowed[Reader]) -> View from reader:
    return View(reader=reader)

"#;
    let bodies = [
        (
            "a field view beside a writable borrow",
            "def run(mut reached: BorrowedMut[Readers], mut cache: BorrowedMut[Cache]) -> int:\n    let cutoff: Borrowed[Cutoff] = reached.cutoff\n    return select(cache, cutoff)\n",
            None,
        ),
        (
            "the field in place",
            "def run(mut reached: BorrowedMut[Readers], mut cache: BorrowedMut[Cache]) -> int:\n    return select(cache, reached.cutoff)\n",
            None,
        ),
        (
            "a local's loan into a writable list of views",
            "def run(mut views: list[View]) -> None:\n    reader = Reader(text=\"a\")\n    views.append(view_of(reader))\n",
            Some("INCAN-T0126"),
        ),
    ];
    for (name, body, refusal) in bodies {
        let mut checker = TypeChecker::default();
        if let Err(errors) = checker.check_test_program(&parsed(&format!("{declarations}\n\n{body}"))?) {
            checker.errors = errors;
        }
        assert_eq!(
            error_codes(&checker),
            refusal.map(Some).into_iter().collect::<Vec<_>>(),
            "{name}: {:?}",
            checker.errors
        );
    }
    Ok(())
}
