//! A restored namespace answers every lookup a consumer makes as the namespace its module's fresh check sealed: a
//! subclass's inherited members, an enum's constructors, a trait's methods, and the declarations a facade re-exports,
//! relatively or from the source root.

use super::{Arc, CheckedNamespaceInterface, CompileError, ModuleDependencyInterface, Program, TypeChecker};

mod property_contracts;
mod row_held_facts;
mod shadowed_declarations;

/// A base class, an enum with a payload constructor, and a trait whose method has a default body.
const PARTS: &str = concat!(
    "pub enum Lookup:\n    Found(int)\n    Missing\n\n",
    "pub trait Named:\n    def name(self) -> str:\n        return \"named\"\n\n",
    "pub class Cells with Named:\n    pub size: int\n\n",
    "    pub def get(self, index: int) -> int:\n        return index + 3\n\n",
    "pub def find(key: int) -> Lookup:\n    if key > 0:\n        return Lookup.Found(key)\n    return Lookup.Missing\n",
);

/// A subclass of `Cells` declared in another module than its base. `extends` reuses the parent's members but not its
/// trait adoptions, so the subclass adopts `Named` itself to have its default method.
const USES: &str = "from parts import Cells, Named\n\npub class Grid extends Cells with Named:\n    pub rows: int\n";

/// A facade that re-exports the enum of `parts` and a function returning it.
const FACADE: &str = "pub from parts import Lookup, find\n";

/// The same facade, naming `parts` from the source root.
const ROOTED: &str = "pub from loaf.parts import Lookup, find\n";

/// The provider modules, in the order a consumer's checker reads them.
const MODULES: [&str; 4] = ["parts", "uses", "facade", "rooted"];

/// Consumers that each reach one kind of fact through the namespaces of the providers.
const CONSUMERS: [(&str, &str); 8] = [
    (
        "inherited method",
        "from uses import Grid\n\ndef main() -> None:\n    println(Grid(size=1, rows=2).get(1))\n",
    ),
    (
        "inherited field and trait method",
        "from uses import Grid\n\ndef main() -> None:\n    grid = Grid(size=1, rows=2)\n    println(grid.size + grid.rows)\n    println(grid.name())\n",
    ),
    (
        "enum constructor pattern",
        "from parts import Lookup, find\n\ndef main() -> None:\n    if let Lookup.Found(value) = find(2):\n        println(value)\n",
    ),
    (
        "enum constructor and match",
        "from parts import Lookup\n\ndef main() -> None:\n    match Lookup.Found(1):\n        Lookup.Found(value) => println(value)\n        Lookup.Missing => println(0)\n",
    ),
    (
        "re-exported enum constructor pattern",
        "from facade import Lookup, find\n\ndef main() -> None:\n    if let Lookup.Found(value) = find(2):\n        println(value)\n",
    ),
    (
        "re-exported enum match",
        "from facade import Lookup, find\n\ndef main() -> None:\n    match find(0):\n        Lookup.Found(value) => println(value)\n        Lookup.Missing => println(0)\n",
    ),
    (
        "enum constructor re-exported from the source root",
        "from rooted import Lookup\n\ndef main() -> None:\n    mut value = Lookup.Missing\n    value = Lookup.Found(1)\n    match value:\n        Lookup.Found(found) => println(found)\n        Lookup.Missing => println(0)\n",
    ),
    (
        "function re-exported from the source root",
        "from rooted import Lookup, find\n\ndef main() -> None:\n    if let Lookup.Found(value) = find(2):\n        println(value)\n",
    ),
];

/// The parsed program of `source`, with lexer or parser errors rendered as the failure.
fn program(source: &str) -> Result<Program, String> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
}

/// A checker for the module `name` that knows the logical paths of the provider modules `modules`.
fn configured(name: &str, modules: &[&str]) -> TypeChecker {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec![name.to_owned()]));
    for &module in modules {
        checker.register_dependency_module_path_segments(module, vec![module.to_owned()]);
    }
    checker
}

/// The namespace of one checked module, as its fresh check sealed it and as a later build restores it.
struct Sealed {
    fresh: Arc<ModuleDependencyInterface>,
    retained: CheckedNamespaceInterface,
    restored: Arc<ModuleDependencyInterface>,
}

/// Seal the namespace of `name` from `checker`, which checked `source`.
fn seal(name: &str, source: &Program, checker: &mut TypeChecker) -> Result<Sealed, String> {
    let path = vec![name.to_owned()];
    let fresh = checker.seal_current_module_dependency_interface(
        name,
        source,
        crate::module::exported_symbols(source).into(),
        true,
    );
    let retained = CheckedNamespaceInterface::from_checked(name, &path, source, checker)?
        .ok_or_else(|| format!("`{name}` published no checked namespace"))?;
    let retained = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?;
    let restored = retained.installable()?;
    Ok(Sealed {
        fresh,
        retained,
        restored,
    })
}

/// The sources of the providers, and their namespaces: `uses` and `facade` checked against the restored `parts`, as
/// an edit build that reuses `parts` checks them.
fn providers() -> Result<(Vec<Program>, Vec<Sealed>), String> {
    providers_of(&MODULES, &[PARTS, USES, FACADE, ROOTED])
}

/// The sources of the provider modules `modules`, whose sources are `texts`, and their namespaces: the first checked
/// alone, each later one against the restored namespace of the first, as an edit build that reuses it checks them.
fn providers_of(modules: &[&str], texts: &[&str]) -> Result<(Vec<Program>, Vec<Sealed>), String> {
    let sources = texts.iter().copied().map(program).collect::<Result<Vec<_>, _>>()?;
    let mut checker = configured(modules[0], modules);
    checker
        .check_test_program(&sources[0])
        .map_err(|errors| format!("{}: {errors:?}", modules[0]))?;
    let mut sealed = vec![seal(modules[0], &sources[0], &mut checker)?];
    let empty = program("")?;
    for (&name, source) in modules.iter().zip(&sources).skip(1) {
        let mut checker = configured(name, modules);
        checker.select_dependency_interfaces(vec![Arc::clone(&sealed[0].restored)]);
        checker
            .check_test_program_with_imports(source, &[(modules[0], &empty)])
            .map_err(|errors| format!("{name}: {errors:?}"))?;
        sealed.push(seal(name, source, &mut checker)?);
    }
    Ok((sources, sealed))
}

/// Check `consumer` against the providers' namespaces `interfaces`, or against their sources when there are none, and
/// return the messages of its refusals.
fn check_against(
    consumer: &Program,
    sources: &[Program],
    interfaces: Option<Vec<Arc<ModuleDependencyInterface>>>,
) -> Vec<String> {
    refusals_against(consumer, &MODULES, sources, interfaces)
        .into_iter()
        .map(|error| error.message)
        .collect()
}

/// Check `consumer` against the namespaces `interfaces` of the provider modules `modules`, or against their sources
/// when there are none, and return its refusals.
fn refusals_against(
    consumer: &Program,
    modules: &[&str],
    sources: &[Program],
    interfaces: Option<Vec<Arc<ModuleDependencyInterface>>>,
) -> Vec<CompileError> {
    let mut checker = configured("main", modules);
    let Ok(empty) = program("") else {
        return vec![CompileError::new(
            "the empty module does not parse".into(),
            Default::default(),
        )];
    };
    let read = match interfaces {
        Some(interfaces) => {
            checker.select_dependency_interfaces(interfaces);
            modules.iter().map(|&name| (name, &empty)).collect::<Vec<_>>()
        }
        None => modules.iter().copied().zip(sources).collect(),
    };
    checker
        .check_test_program_with_imports(consumer, &read)
        .err()
        .unwrap_or_default()
}

/// Every table a consumer's checker reads from a restored namespace holds what the fresh check sealed.
#[test]
fn a_restored_namespace_holds_every_table_its_fresh_check_sealed() -> Result<(), String> {
    property_contracts::check()?;
    let (_, sealed) = providers()?;
    assert_eq!(
        differing_tables(&MODULES, &sealed),
        Vec::<String>::new(),
        "the restored namespaces differ in these tables"
    );
    Ok(())
}

/// The tables, by module, in which the restored namespace of one of the modules `modules` differs from the namespace
/// its fresh check sealed.
fn differing_tables(modules: &[&str], sealed: &[Sealed]) -> Vec<String> {
    let mut differing = Vec::new();
    for (name, namespace) in modules.iter().zip(sealed) {
        let fresh = namespace.fresh.snapshot();
        let restored = namespace.restored.snapshot();
        assert_eq!(fresh.version, restored.version);
        for (table, restored_table) in fresh.tables.iter().zip(&restored.tables) {
            assert_eq!(table.name, restored_table.name);
            if table.entries != restored_table.entries {
                differing.push(format!("{name}: {}", table.name));
            }
        }
    }
    differing
}

/// Each consumer checks against the restored namespaces of the providers as against the fresh ones, and as against
/// their sources.
#[test]
fn a_consumer_resolves_through_a_restored_namespace_as_through_a_fresh_one() -> Result<(), String> {
    let (sources, sealed) = providers()?;
    let mut refused = Vec::new();
    for (kind, source) in CONSUMERS {
        let consumer = program(source)?;
        let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
        let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
        for (route, interfaces) in [("source", None), ("fresh", Some(fresh)), ("restored", Some(restored))] {
            let errors = check_against(&consumer, &sources, interfaces);
            if !errors.is_empty() {
                refused.push(format!("{kind} through the {route} namespaces: {errors:?}"));
            }
        }
    }
    assert_eq!(refused, Vec::<String>::new());
    Ok(())
}

/// A module's own non-pub import is not part of what it exports: a consumer that names it is refused alike through the
/// sources, the fresh namespaces and the restored ones.
#[test]
fn a_non_pub_import_is_refused_alike_through_every_route() -> Result<(), String> {
    let (sources, sealed) = providers()?;
    let consumer = program("from uses import Cells\n\ndef main() -> None:\n    println(Cells(size=1).size)\n")?;
    let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
    let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
    let refusal = vec!["`Cells` is not exported by `uses`".to_owned()];
    for interfaces in [None, Some(fresh), Some(restored)] {
        assert_eq!(check_against(&consumer, &sources, interfaces), refusal);
    }
    Ok(())
}

/// An inherited method keeps the owner that declares it: the subclass's namespace names it for its consumers, and only
/// the base class's namespace owns it for lowering.
#[test]
fn an_inherited_method_stays_owned_by_the_class_that_declares_it() -> Result<(), String> {
    let (_, sealed) = providers()?;
    let owned = |namespace: &Sealed| {
        let owners = namespace.retained.lowering_member_owners();
        owners
            .into_keys()
            .map(|identity| identity.declaration_name)
            .collect::<Vec<_>>()
    };
    let base = owned(&sealed[0]);
    assert_eq!(base.iter().filter(|name| name.as_str() == "get").count(), 1, "{base:?}");
    assert_eq!(
        owned(&sealed[1]),
        Vec::<String>::new(),
        "the subclass declares no method"
    );
    Ok(())
}

/// A consumer's own trait named like the provider's trait that `Grid` adopts, with a method of the same name and
/// another result type.
const SHADOWING_TRAIT: &str = "trait Named:\n    def name(self) -> int:\n        return 1\n\n";

/// Consumers of `Grid` beside their own `Named`, each with whether its check is refused and whether the refusal carries
/// the note that names both traits with their modules.
const SHADOWED_CONSUMERS: [(&str, &str, bool, bool); 4] = [
    (
        "an `int` binding of the adopted method",
        "def main() -> None:\n    value: int = Grid(size=1, rows=2).name()\n    println(value)\n",
        true,
        true,
    ),
    (
        "a `str` binding of the adopted method",
        "def main() -> None:\n    value: str = Grid(size=1, rows=2).name()\n    println(value)\n",
        false,
        false,
    ),
    (
        "`Grid` for a bound on the consumer's own trait",
        "def take[T with Named](value: T) -> int:\n    return value.name()\n\ndef main() -> None:\n    println(take(Grid(size=1, rows=2)))\n",
        true,
        false,
    ),
    (
        "`Grid` for a bound on the trait it adopts",
        "def take[T with parts.Named](value: T) -> str:\n    return value.name()\n\ndef main() -> None:\n    println(take(Grid(size=1, rows=2)))\n",
        false,
        false,
    ),
];

/// A trait is the declaration it came from: a method `Grid` gets from the trait it adopts is typed by the provider's
/// `Named`, not by the consumer's own `Named`, and `Grid` meets a bound on the provider's `Named` only, through the
/// providers' sources and through their fresh and restored namespaces.
#[test]
fn a_method_call_resolves_through_the_adopted_trait_not_a_same_named_one_in_scope() -> Result<(), String> {
    let (sources, sealed) = providers()?;
    let mut wrong = Vec::new();
    for (kind, body, refused, noted) in SHADOWED_CONSUMERS {
        let consumer = program(&format!(
            "import parts\nfrom uses import Grid\n\n{SHADOWING_TRAIT}{body}"
        ))?;
        let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
        let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
        for (route, interfaces) in [("source", None), ("fresh", Some(fresh)), ("restored", Some(restored))] {
            let errors = refusals_against(&consumer, &MODULES, &sources, interfaces);
            let names_both = errors.iter().any(|error| {
                error.notes().iter().any(|note| {
                    note.contains("trait `Named` of module `parts`") && note.contains("`Named` of module `main`")
                })
            });
            if errors.is_empty() == refused || names_both != noted {
                let shown = errors
                    .iter()
                    .map(|error| format!("{} {:?}", error.message, error.notes()))
                    .collect::<Vec<_>>();
                wrong.push(format!("{kind} through the {route} namespaces: {shown:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// A consumer's own class named like the base class of `Grid`, whose field and method of the same names have other
/// types.
const SHADOWING_CLASS: &str =
    "class Cells:\n    pub size: str\n\n    pub def get(self, index: int) -> str:\n        return \"cell\"\n\n";

/// A member `Grid` inherits is typed by its base class's declaration, the provider's `Cells`, not by the consumer's own
/// `Cells`, through the providers' sources and through their fresh and restored namespaces.
#[test]
fn an_inherited_member_resolves_through_the_base_class_not_a_same_named_one_in_scope() -> Result<(), String> {
    let (sources, sealed) = providers()?;
    let mut wrong = Vec::new();
    for (member, binding, refused) in [
        ("size", "int", false),
        ("size", "str", true),
        ("get(1)", "int", false),
        ("get(1)", "str", true),
    ] {
        let consumer = program(&format!(
            "from uses import Grid\n\n{SHADOWING_CLASS}def main() -> None:\n    value: {binding} = Grid(size=1, rows=2).{member}\n    println(value)\n"
        ))?;
        let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
        let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
        for (route, interfaces) in [("source", None), ("fresh", Some(fresh)), ("restored", Some(restored))] {
            let errors = check_against(&consumer, &sources, interfaces);
            if errors.is_empty() == refused {
                wrong.push(format!(
                    "`{binding}` binding of `{member}` through the {route} namespaces: {errors:?}"
                ));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}
