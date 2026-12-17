//! Generic bounds through the installed prelude publication path.

use super::{TypeChecker, parse};

/// Publish a small standard Loaf with the same declaring-module and prelude-reexport paths as the installed SDK.
pub(crate) fn published_prelude(
    source: &str,
    module: &str,
    directory: &std::path::Path,
) -> Result<std::sync::Arc<crate::loaf_index::LoafIndex>, Box<dyn std::error::Error>> {
    published_prelude_with_modules(source, module, &[], directory)
}

/// Publish additional explicit-import modules in the prelude's Loaf without re-exporting them in the prelude.
pub(crate) fn published_prelude_with_modules(
    source: &str,
    module: &str,
    explicit_modules: &[(&str, &str)],
    directory: &std::path::Path,
) -> Result<std::sync::Arc<crate::loaf_index::LoafIndex>, Box<dyn std::error::Error>> {
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;
    use incan_lang::lang::stdlib;

    let package = stdlib::find_namespace(stdlib::STDLIB_PRELUDE_SEGMENT)
        .and_then(|namespace| namespace.package)
        .ok_or("no standard Loaf owns the prelude")?;
    let path: Vec<String> = module.split('.').map(str::to_owned).collect();
    let prelude = vec![stdlib::STDLIB_PRELUDE_SEGMENT.to_owned()];
    let protocols = parse(source)?;
    let names = protocols
        .declarations
        .iter()
        .filter_map(crate::typechecker::declaration_name)
        .collect::<Vec<_>>()
        .join(", ");
    let exports = parse(&format!("pub from {module} import {names}\n"))?;
    let key = path.join("_");

    let mut provider = TypeChecker::new();
    provider.set_current_package_identity(Some(package.to_owned()));
    provider.set_current_module_path(Some(path.clone()));
    provider
        .check_test_program(&protocols)
        .map_err(|errors| format!("{errors:?}"))?;
    let protocol_api = collect_checked_api_metadata(&protocols, &provider, path.clone());
    let protocol_exports = collect_checked_public_exports(&protocols, &provider);

    let mut facade = TypeChecker::new();
    facade.set_current_package_identity(Some(package.to_owned()));
    facade.set_current_module_path(Some(prelude.clone()));
    facade.register_dependency_module_path_segments(&key, path.clone());
    facade
        .check_test_program_with_imports(&exports, &[(&key, &protocols)])
        .map_err(|errors| format!("{errors:?}"))?;
    let prelude_api = collect_checked_api_metadata(&exports, &facade, prelude.clone());
    let prelude_exports = collect_checked_public_exports(&exports, &facade);
    let mut modules = vec![protocol_api, prelude_api];
    let mut module_exports = vec![(path, protocol_exports), (prelude, prelude_exports)];
    for (module, source) in explicit_modules {
        let path: Vec<String> = module.split('.').map(str::to_owned).collect();
        let program = parse(source)?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some(package.to_owned()));
        checker.set_current_module_path(Some(path.clone()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        modules.push(collect_checked_api_metadata(&program, &checker, path.clone()));
        module_exports.push((path, collect_checked_public_exports(&program, &checker)));
    }
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules,
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new(package, "0.6.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports(package, &api, &module_exports)?;
    manifest.contract_metadata.api = Some(api);
    let stem = incan_loaf_names::artifact_stem(package);
    manifest.write_checked_interface(&directory.join(format!("{stem}.incnlib")))?;
    Ok(std::sync::Arc::new(LoafIndex::deferred([(
        package.to_owned(),
        package.to_owned(),
        directory.to_owned(),
        true,
    )])?))
}

/// Check a consumer whose generic bounds and adopters come from different source modules.
fn check_prelude_bound(
    module: &str,
    protocols: &str,
    adopter_module: &str,
    adopter: &str,
    bounds: &str,
    main: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let module = module.strip_prefix("std.").ok_or("expected a standard module")?;
    let directory = tempfile::tempdir()?;
    let loaves = published_prelude(protocols, module, directory.path())?;
    let adopter = parse(adopter)?;
    let bounds = parse(bounds)?;
    let dependencies = [(adopter_module, &adopter), ("bounds", &bounds)];
    let mut interfaces = Vec::new();
    for (name, program) in dependencies {
        let path = vec![name.to_owned()];
        let mut provider = TypeChecker::new();
        provider.set_current_module_path(Some(path.clone()));
        provider.set_loaves(std::sync::Arc::clone(&loaves));
        provider
            .check_test_program(program)
            .map_err(|errors| format!("{name}: {errors:?}"))?;
        let exports = crate::module::exported_symbols(program).into();
        interfaces.push(provider.seal_current_module_dependency_interface(name, program, exports, true));
    }
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    checker.select_dependency_interfaces(interfaces);
    checker
        .check_test_program_with_imports(&parse(main)?, &dependencies)
        .map_err(|errors| format!("{errors:?}").into())
}

/// The standard prelude and an explicit import select the same callable trait declarations.
#[test]
fn prelude_callable_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let protocols = r#"
pub trait Callable[Signature]:
    pass
"#;
    check_prelude_bound(
        "std.traits.callable",
        protocols,
        "calls",
        r#"
from std.traits.callable import Callable


pub model Seven with Callable[() -> int]:
    def __call__(self) -> int:
        return 7


pub model Double with Callable[(int) -> int]:
    def __call__(self, value: int) -> int:
        return value * 2


pub model Sum2 with Callable[(int, int) -> int]:
    def __call__(self, a: int, b: int) -> int:
        return a + b
"#,
        r#"
"""Generic functions use the prelude's Callable trait without an explicit import."""


pub def call0[F with Callable[() -> int]](f: F) -> int:
    return f()


pub def call1[F with Callable[(int) -> int]](f: F, x: int) -> int:
    return f(x)


pub def call2[F with Callable[(int, int) -> int]](f: F, x: int, y: int) -> int:
    return f(x, y)
"#,
        r#"
from bounds import call0, call1, call2
from calls import Double, Seven, Sum2


def main() -> None:
    println(f"{call0(Seven())} {call1(Double(), 21)} {call2(Sum2(), 2, 3)}")
"#,
    )?;
    check_prelude_bound(
        "std.traits.callable",
        protocols,
        "calls",
        r#"
pub model Seven with Callable[() -> int]:
    def __call__(self) -> int:
        return 7
"#,
        r#"
from std.traits.callable import Callable as Zero

pub def invoke[F with Zero[() -> int]](function: F) -> int:
    return function()
"#,
        r#"
from bounds import invoke
from calls import Seven

def main() -> None:
    println(invoke(Seven()))
"#,
    )
}

/// The standard prelude and an explicit import select the same collection trait declarations.
#[test]
fn prelude_collection_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.derives.collection",
        r#"
pub trait Contains[T]:
    def __contains__(self, item: T) -> bool
pub trait Len:
    def __len__(self) -> int
"#,
        "bag",
        r#"
from std.derives.collection import Contains, Len


pub model Bag with Contains[int], Len:
    pub items: list[int]

    def __contains__(self, item: int) -> bool:
        return item in self.items

    def __len__(self) -> int:
        return len(self.items)
"#,
        r#"
"""Generic functions bounded by the prelude's collection protocols, with no import: the prelude makes them ambient."""


pub def has[T with Contains[int]](values: T, item: int) -> bool:
    return item in values


pub def size[T with Len](values: T) -> int:
    return len(values)
"#,
        r#"
from bounds import has, size
from bag import Bag


def main() -> None:
    bag = Bag(items=[1, 2, 3])
    println(f"{has(bag, 2)} {has(bag, 9)} {size(bag)}")
"#,
    )
}

/// The standard prelude and an explicit import select the same indexing trait declarations.
#[test]
fn prelude_indexing_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.traits.indexing",
        r#"
pub trait Index[K, V]:
    def __getitem__(self, key: K) -> V
pub trait IndexMut[K, V]:
    def __setitem__(self, key: K, value: V) -> None
pub trait Sliceable[T]:
    def __getslice__(self, start: Option[int], end: Option[int], step: Option[int]) -> list[T]
"#,
        "letters",
        r#"
from std.traits.indexing import Index, IndexMut, Sliceable


pub model Letters with Index[int, str], IndexMut[int, str], Sliceable[str]:
    pub values: list[str]

    def __getitem__(self, key: int) -> str:
        return self.values[key]

    def __setitem__(self, key: int, value: str) -> None:
        println(f"set {key} {value}")

    def __getslice__(self, start: Option[int], end: Option[int], step: Option[int]) -> list[str]:
        return self.values[0:2]
"#,
        r#"
"""Generic functions bounded by the prelude's indexing traits, with no import: the prelude makes them ambient."""


pub def first[T with Index[int, str]](values: T) -> str:
    return values[0]


pub def replace_first[T with IndexMut[int, str]](mut values: T, value: str) -> None:
    values[0] = value


pub def kept[T with Sliceable[str]](values: T) -> T:
    return values
"#,
        r#"
from bounds import first, kept, replace_first
from letters import Letters


def main() -> None:
    letters = Letters(values=["a", "b", "c"])
    replace_first(Letters(values=["a", "b", "c"]), "z")
    println(f"{first(kept(letters))} {len(letters.values)}")
"#,
    )
}

/// The standard prelude and an explicit import select the same operator trait declarations.
#[test]
fn prelude_operator_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.traits.ops",
        r#"
pub trait Add[R, O]:
    def __add__(self, other: R) -> O
pub trait Sub[R, O]:
    def __sub__(self, other: R) -> O
pub trait Mul[R, O]:
    def __mul__(self, other: R) -> O
pub trait Div[R, O]:
    def __div__(self, other: R) -> O
pub trait Neg[O]:
    def __neg__(self) -> O
pub trait Mod[R, O]:
    def __mod__(self, other: R) -> O
"#,
        "money",
        r#"
from std.traits.ops import Add, Div, Mod, Mul, Neg, Sub


pub model Cents with Add[Cents, Cents], Sub[Cents, Cents], Mul[Cents, Cents], Div[Cents, Cents], Neg[Cents], Mod[Cents, Cents]:
    pub value: int

    def __add__(self, other: Cents) -> Cents:
        return Cents(value=self.value + other.value)

    def __sub__(self, other: Cents) -> Cents:
        return Cents(value=self.value - other.value)

    def __mul__(self, other: Cents) -> Cents:
        return Cents(value=self.value * other.value)

    def __div__(self, other: Cents) -> Cents:
        return Cents(value=self.value // other.value)

    def __neg__(self) -> Cents:
        return Cents(value=0 - self.value)

    def __mod__(self, other: Cents) -> Cents:
        return Cents(value=self.value % other.value)
"#,
        r#"
"""Generic functions bounded by the prelude's operator traits, with no import: the prelude makes them ambient."""


pub def plus[T with Add[T, T]](a: T, b: T) -> T:
    return a + b


pub def minus[T with Sub[T, T]](a: T, b: T) -> T:
    return a - b


pub def times[T with Mul[T, T]](a: T, b: T) -> T:
    return a * b


pub def over[T with Div[T, T]](a: T, b: T) -> T:
    return a / b


pub def negated[T with Neg[T]](a: T) -> T:
    return -a


pub def modulo[T with Mod[T, T]](a: T, b: T) -> T:
    return a % b
"#,
        r#"
from bounds import minus, modulo, negated, over, plus, times
from money import Cents


def main() -> None:
    a = Cents(value=3)
    b = Cents(value=2)
    six = Cents(value=6)
    println(
        f"{plus(a, b).value} {minus(a, b).value} {times(a, b).value} {over(six, b).value} {negated(a).value} "
        + f"{modulo(a, b).value}",
    )
"#,
    )
}

/// `Reconstruct` names `Walk` in the standard module that declares both. A model that adopts only `Reconstruct`
/// keeps an implementation record for `Walk`'s slot, filled by its own method, so a standard Loaf's generic `Walk`
/// bound reaches it (#4308).
#[test]
fn a_supertrait_named_in_a_standard_module_keeps_the_adopters_slot_records() -> Result<(), Box<dyn std::error::Error>> {
    let protocols = r#"
pub trait Walk:
    def walk(self) -> int: ...

pub trait Reconstruct with Walk:
    @staticmethod
    def build() -> Self: ...
"#;
    let adopter = r#"
from std.reflection import Reconstruct


model Item with Reconstruct:
    value: int

    def walk(self) -> int:
        return self.value

    @staticmethod
    def build() -> Item:
        return Item(value=1)
"#;
    let directory = tempfile::tempdir()?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(published_prelude(protocols, "reflection", directory.path())?);
    let program = parse(adopter)?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = crate::body_ir::ProviderOperationCatalog::new();
    let context = crate::body_ir::BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    let slots = module
        .trait_implementations
        .iter()
        .map(|record| {
            (
                record.method.declaration_name.as_str(),
                record.implementation.declaration_name.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert!(slots.contains(&("walk", "walk")), "{slots:?}");
    assert!(slots.contains(&("build", "build")), "{slots:?}");
    Ok(())
}
