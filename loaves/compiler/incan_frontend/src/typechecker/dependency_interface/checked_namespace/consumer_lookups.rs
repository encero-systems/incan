//! A restored namespace answers every lookup a consumer makes as the namespace its module's fresh check sealed: a
//! subclass's inherited members, an enum's constructors, a trait's methods, and the declarations a facade re-exports,
//! relatively or from the source root.

use super::{Arc, CheckedNamespaceInterface, CompileError, ModuleDependencyInterface, Program, TypeChecker};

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

/// A checker for the module `name` that knows the logical paths of `parts` and `uses`.
fn configured(name: &str) -> TypeChecker {
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec![name.to_owned()]));
    for module in MODULES {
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
    let sources = [PARTS, USES, FACADE, ROOTED]
        .into_iter()
        .map(program)
        .collect::<Result<Vec<_>, _>>()?;
    let mut checker = configured("parts");
    checker
        .check_test_program(&sources[0])
        .map_err(|errors| format!("parts: {errors:?}"))?;
    let mut sealed = vec![seal("parts", &sources[0], &mut checker)?];
    let empty = program("")?;
    for (name, source) in MODULES.into_iter().zip(&sources).skip(1) {
        let mut checker = configured(name);
        checker.select_dependency_interfaces(vec![Arc::clone(&sealed[0].restored)]);
        checker
            .check_test_program_with_imports(source, &[("parts", &empty)])
            .map_err(|errors| format!("{name}: {errors:?}"))?;
        sealed.push(seal(name, source, &mut checker)?);
    }
    Ok((sources, sealed))
}

/// Check `consumer` against the providers' namespaces `interfaces`, or against their sources when there are none.
fn check_against(
    consumer: &Program,
    sources: &[Program],
    interfaces: Option<Vec<Arc<ModuleDependencyInterface>>>,
) -> Vec<String> {
    let mut checker = configured("main");
    let Ok(empty) = program("") else {
        return vec!["the empty module does not parse".into()];
    };
    let read = match interfaces {
        Some(interfaces) => {
            checker.select_dependency_interfaces(interfaces);
            MODULES.into_iter().map(|name| (name, &empty)).collect::<Vec<_>>()
        }
        None => MODULES.into_iter().zip(sources).collect(),
    };
    let errors: Vec<CompileError> = checker
        .check_test_program_with_imports(consumer, &read)
        .err()
        .unwrap_or_default();
    errors.into_iter().map(|error| error.message).collect()
}

/// Every table a consumer's checker reads from a restored namespace holds what the fresh check sealed.
#[test]
fn a_restored_namespace_holds_every_table_its_fresh_check_sealed() -> Result<(), String> {
    let (_, sealed) = providers()?;
    let mut differing = Vec::new();
    for (name, namespace) in MODULES.into_iter().zip(&sealed) {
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
    assert_eq!(
        differing,
        Vec::<String>::new(),
        "the restored namespaces differ in these tables"
    );
    Ok(())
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
