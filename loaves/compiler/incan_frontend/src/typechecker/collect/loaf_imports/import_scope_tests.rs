//! Exercise lexical imports through source collection, checked interfaces and stored namespace restoration.

use std::sync::Arc;

use super::canonical_remapping_tests::parse;
use super::rust_reexport_chain_tests::{TestResult, installed, published_root};
use crate::loaf_index::LoafIndex;
use crate::typechecker::{CheckedNamespaceInterface, DependencyInterfacePreparationCache, TypeChecker};

/// One declaration kind with independently owned local and compiled declarations of the same spelling.
struct CollisionCase {
    name: &'static str,
    local: &'static str,
    foreign: &'static str,
    command: &'static str,
    value: &'static str,
}

/// Every declaration kind uses the same scope boundary; nominal cases also retain runtime layout evidence.
fn cases() -> [CollisionCase; 9] {
    [
        CollisionCase {
            name: "model",
            local: r#"pub model Envelope:
    pub size: int
"#,
            foreign: r#"pub model Envelope:
    pub name: str
"#,
            command: r#"def command(frame: Envelope) -> int:
    return frame.size"#,
            value: r#"command(Envelope(size=1))"#,
        },
        CollisionCase {
            name: "class",
            local: r#"pub class Envelope:
    pub size: int
"#,
            foreign: r#"pub class Envelope:
    pub name: str
"#,
            command: r#"def command(frame: Envelope) -> int:
    return frame.size"#,
            value: r#"command(Envelope(size=1))"#,
        },
        CollisionCase {
            name: "enum",
            local: r#"pub enum Envelope:
    Local(int)
"#,
            foreign: r#"pub enum Envelope:
    Foreign(str)
"#,
            command: r#"def command(frame: Envelope) -> int:
    match frame:
        Envelope.Local(value) => return value"#,
            value: r#"command(Envelope.Local(1))"#,
        },
        CollisionCase {
            name: "trait",
            local: r#"pub trait Envelope:
    def size(self) -> int

pub model Frame with Envelope:
    def size(self) -> int:
        return 1
"#,
            foreign: r#"pub trait Envelope:
    def name(self) -> str
"#,
            command: r#"def command[T with Envelope](frame: T) -> int:
    return frame.size()"#,
            value: r#"command(Frame())"#,
        },
        CollisionCase {
            name: "alias",
            local: r#"pub type Envelope = int
"#,
            foreign: r#"pub type Envelope = str
"#,
            command: r#"def command(frame: Envelope) -> int:
    return frame"#,
            value: r#"command(1)"#,
        },
        CollisionCase {
            name: "nominal-alias",
            local: "pub model Frame:\n    pub size: int\n\npub type Envelope = Frame\n",
            foreign: "pub model Frame:\n    pub name: str\n\npub type Envelope = Frame\n",
            command: "def command(frame: Envelope) -> int:\n    return frame.size\n",
            value: "command(Frame(size=1))",
        },
        CollisionCase {
            name: "newtype",
            local: r#"pub type Envelope = newtype int:
    pub def size(self) -> int:
        return self.0
"#,
            foreign: r#"pub type Envelope = newtype str
"#,
            command: r#"def command(frame: Envelope) -> int:
    return frame.size()"#,
            value: r#"command(Envelope(1))"#,
        },
        CollisionCase {
            name: "function",
            local: r#"pub def Envelope() -> int:
    return 1
"#,
            foreign: r#"pub def Envelope() -> str:
    return "x"
"#,
            command: "",
            value: r#"Envelope()"#,
        },
        CollisionCase {
            name: "const",
            local: r#"pub const Envelope: int = 1
"#,
            foreign: r#"pub const Envelope: str = "x"
"#,
            command: "",
            value: r#"Envelope"#,
        },
    ]
}

/// Configure the same declaring package and dependency preparation shared by a module-graph check.
fn checker(module: &str, loaves: &Arc<LoafIndex>, cache: &DependencyInterfacePreparationCache) -> TypeChecker {
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("application".into()));
    checker.set_current_module_path(Some(vec![module.into()]));
    for name in ["channel", "reader", "second"] {
        checker.register_dependency_module_path_segments(name, vec![name.into()]);
    }
    checker.set_loaves(Arc::clone(loaves));
    checker.set_dependency_interface_preparation_cache(cache.clone());
    checker
}

/// Cross the source, fresh checked and restored checked boundaries in both independent-provider orders.
fn check_graph(case: &CollisionCase, loaves: &Arc<LoafIndex>, import: &str, alias: bool, two: bool) -> TestResult {
    let cache = DependencyInterfacePreparationCache::default();
    let local = if alias {
        case.local.replace("Envelope", "Parcel")
    } else {
        case.local.into()
    };
    let imports = if matches!(case.name, "trait" | "nominal-alias") {
        "Envelope, Frame"
    } else {
        "Envelope"
    };
    let main = format!(
        "from channel import {imports}\nfrom reader import read\n\n{}\n\ndef main() -> None:\n    println(f\"{{{}}} {{read()}}\")\n",
        case.command, case.value,
    );
    let main = if alias {
        main.replace("Envelope", "Parcel")
    } else {
        main
    };
    let main = parse(&main)?;
    let reader = parse(&format!("{import}\n\npub def read() -> str:\n    return \"x\"\n"))?;
    let channel = parse(&local)?;
    let second = parse("from pub::other import Envelope\n\npub def second() -> str:\n    return \"x\"\n")?;
    let mut sources = vec![("channel", &channel), ("reader", &reader)];
    if two {
        sources.insert(1, ("second", &second));
    }
    let mut sealed = Vec::new();
    let mut stored = Vec::new();
    for (name, program) in &sources {
        let mut provider = checker(name, loaves, &cache);
        provider
            .check_test_program(program)
            .map_err(|errors| format!("{} {name}: {errors:?}", case.name))?;
        let exports = crate::module::exported_symbols(program).into();
        sealed.push(provider.seal_current_module_dependency_interface(name, program, exports, true));
        stored.push(
            CheckedNamespaceInterface::from_checked(name, &[name.to_string()], program, &provider)?
                .ok_or("missing stored namespace")?
                .installable()?,
        );
    }
    for interfaces in [None, Some(sealed), Some(stored)] {
        for reverse in [false, true] {
            let mut consumer = checker("consumer", loaves, &cache);
            let mut dependencies = sources.clone();
            if reverse {
                dependencies.reverse();
            }
            if let Some(interfaces) = &interfaces {
                let mut selected = interfaces.clone();
                if reverse {
                    selected.reverse();
                }
                consumer.select_dependency_interfaces(selected);
            }
            consumer
                .check_test_program_with_imports(&main, &dependencies)
                .map_err(|errors| {
                    format!(
                        "{} {import} (stored={}, reverse={reverse}): {errors:?}",
                        case.name,
                        interfaces.is_some()
                    )
                })?;
            let name = if alias { "Parcel" } else { "Envelope" };
            assert!(
                consumer.public_library_type_identities.get(name).is_none(),
                "provider alias leaked: {} {import}",
                case.name
            );
            if let Some(identity) = consumer
                .symbols
                .module_type_identity(name)
                .filter(|identity| incan_semantics_core::body_ir::nominal_carrier_key(identity).is_some())
            {
                assert_eq!(consumer.checked_nominal_type_identities().get(name), Some(identity));
            }
        }
    }
    Ok(())
}

/// The same short name stays lexical for every declaration kind, import route and checked-interface route.
pub(super) fn dependency_imports_are_lexical() -> TestResult {
    cyclic_facade_signatures_keep_declared_types()?;
    reexported_errors_preserve_inference()?;
    for case in cases() {
        let directory = tempfile::tempdir()?;
        let shape = installed(
            directory.path(),
            &published_root("shapes", case.foreign, LoafIndex::default())?,
        )?;
        let other = installed(
            directory.path(),
            &published_root("other", case.foreign, LoafIndex::default())?,
        )?;
        let bridge = installed(
            directory.path(),
            &published_root(
                "bridge",
                "pub from pub::shapes import Envelope\n",
                LoafIndex::new([shape.clone()])?,
            )?,
        )?;
        let loaves = Arc::new(LoafIndex::new([shape, other, bridge])?);
        for (import, alias, two) in [
            ("from pub::shapes import Envelope", false, false),
            ("from pub::shapes import Envelope as ForeignEnvelope", false, false),
            ("from pub::shapes import Envelope as Parcel", true, false),
            ("import pub::shapes as foreign", false, false),
            ("from pub::shapes import Envelope", false, true),
            ("from pub::bridge import Envelope", false, false),
        ] {
            check_graph(&case, &loaves, import, alias, two)?;
        }
        check_unbound_and_mismatch(&case, &loaves)?;
        let mut ambiguous = checker("ambiguous", &loaves, &DependencyInterfacePreparationCache::default());
        let source = parse("from pub::shapes import Envelope\nfrom pub::other import Envelope\n")?;
        let errors = ambiguous
            .check_test_program(&source)
            .err()
            .ok_or("ambiguous imports were accepted")?;
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("Ambiguous import binding")),
            "{}: {errors:?}",
            case.name
        );
        assert!(
            errors
                .iter()
                .any(|error| error.notes().iter().any(|note| note.contains("shapes"))
                    && error.notes().iter().any(|note| note.contains("other"))),
            "missing declaration origins: {errors:?}"
        );
    }
    Ok(())
}

/// A facade's returned error and a source helper's direct import name the same declaration during inference.
fn reexported_errors_preserve_inference() -> TestResult {
    let directory = tempfile::tempdir()?;
    let base = installed(
        directory.path(),
        &published_root(
            "base",
            "pub model IoError:\n    pub kind: str\n\n    pub def message(self) -> str:\n        return self.kind\n",
            LoafIndex::default(),
        )?,
    )?;
    let facade = installed(
        directory.path(),
        &published_root(
            "facade",
            "pub from pub::base import IoError\n\npub class Path:\n    pub def resolve(self) -> Result[Path, IoError]:\n        return Ok(self)\n",
            LoafIndex::new([base.clone()])?,
        )?,
    )?;
    let loaves = Arc::new(LoafIndex::new([base, facade])?);
    source_facades_bind_foreign_origins(&loaves)?;
    let helper = "from pub::base import IoError\n\npub def io_result[T](result: Result[T, IoError]) -> Result[T, str]:\n    match result:\n        Ok(value) => return Ok(value)\n        Err(error) => return Err(error.message())\n";
    let main = "\ndef main() -> Result[None, str]:\n    path = io_result(Path().resolve())?\n    return Ok(None)\n";
    let cache = DependencyInterfacePreparationCache::default();
    let same = parse(&format!("from pub::facade import Path\n{helper}{main}"))?;
    checker("same", &loaves, &cache)
        .check_test_program(&same)
        .map_err(|errors| format!("same-module generic result: {errors:?}"))?;
    let source = parse(helper)?;
    let main = parse(&format!(
        "from pub::facade import Path\nfrom channel import io_result\n{main}"
    ))?;
    let mut provider = checker("channel", &loaves, &cache);
    provider
        .check_test_program(&source)
        .map_err(|errors| format!("generic result provider: {errors:?}"))?;
    let sealed = provider.seal_current_module_dependency_interface(
        "channel",
        &source,
        crate::module::exported_symbols(&source).into(),
        true,
    );
    let stored = CheckedNamespaceInterface::from_checked("channel", &["channel".into()], &source, &provider)?
        .ok_or("missing generic helper namespace")?
        .installable()?;
    for interface in [None, Some(sealed), Some(stored)] {
        let mut consumer = checker("consumer", &loaves, &cache);
        if let Some(interface) = interface {
            consumer.select_dependency_interfaces(vec![interface]);
        }
        consumer
            .check_test_program_with_imports(&main, &[("channel", &source)])
            .map_err(|errors| {
                format!(
                    "imported generic result: {errors:?}; identities: {:?}",
                    consumer.checked_nominal_type_identities()
                )
            })?;
    }
    Ok(())
}

/// An explicit import from a source facade owns its foreign nominal evidence without leaking the facade's aliases.
fn source_facades_bind_foreign_origins(loaves: &Arc<LoafIndex>) -> TestResult {
    let relay = parse("pub from pub::base import IoError\n")?;
    let source = parse(
        "from relay import IoError\n\npub class LocalReader:\n    pub def read(self) -> Result[int, IoError]:\n        return Ok(1)\n",
    )?;
    let cache = DependencyInterfacePreparationCache::default();
    let mut provider = checker("relay", loaves, &cache);
    provider
        .check_test_program(&relay)
        .map_err(|errors| format!("relay: {errors:?}"))?;
    let sealed = provider.seal_current_module_dependency_interface(
        "relay",
        &relay,
        crate::module::exported_symbols(&relay).into(),
        true,
    );
    let stored = CheckedNamespaceInterface::from_checked("relay", &["relay".into()], &relay, &provider)?
        .ok_or("missing facade namespace")?
        .installable()?;
    for (route, interface) in [None, Some(sealed), Some(stored)].into_iter().enumerate() {
        let mut consumer = checker("local", loaves, &cache);
        consumer.register_dependency_module_path_segments("relay", vec!["relay".into()]);
        if let Some(interface) = interface {
            consumer.select_dependency_interfaces(vec![interface]);
        }
        consumer
            .check_test_program_with_imports(&source, &[("relay", &relay)])
            .map_err(|errors| format!("source facade foreign signature: {errors:?}"))?;
        let declaration = consumer
            .symbols
            .module_type_identity("IoError")
            .cloned()
            .ok_or("source facade import lost its declaration")?;
        let bound = consumer
            .public_library_type_identities
            .get("IoError")
            .ok_or("explicit source import lost its foreign origin")?;
        assert_eq!(bound.canonical.as_ref(), Some(&declaration));
        assert_eq!(
            bound.selected_provider.as_ref(),
            consumer
                .loaves
                .declaring_loaf(&declaration)
                .map(|provider| &provider.artifact.identity)
        );
        let exports = crate::library_exports::collect_checked_public_exports(&source, &consumer);
        let manifest = crate::library_manifest::LibraryManifest::from_checked_exports("application", "0.1.0", &exports);
        let method = manifest
            .exports
            .classes
            .iter()
            .find(|class| class.name == "LocalReader")
            .and_then(|class| class.methods.iter().find(|method| method.name == "read"))
            .ok_or("missing published reader method")?;
        let crate::library_manifest::TypeRef::Applied { args, .. } = &method.return_type else {
            return Err(format!("missing published result: {:?}", method.return_type).into());
        };
        assert!(
            matches!(
                args.get(1),
                Some(crate::library_manifest::TypeRef::Named { origin: Some(_), .. })
            ),
            "published foreign error lost its origin: {:?}",
            method.return_type
        );
        check_reexported_reader(route, &source, &relay, &mut consumer, loaves)?;
        consumer.set_current_package_identity(Some("base".into()));
        consumer.public_library_type_identities.remove("IoError");
        consumer.bind_source_import_nominal("IoError", &declaration);
        assert!(consumer.public_library_type_identities.get("IoError").is_none());
    }
    Ok(())
}

/// Entry aliases supply the facade path, while signature origins belong to the declaration's module.
fn check_reexported_reader(
    route: usize,
    source: &crate::ast::Program,
    relay: &crate::ast::Program,
    provider: &mut TypeChecker,
    loaves: &Arc<LoafIndex>,
) -> TestResult {
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::{CheckedExportReplay, LibraryManifest, TypeRef};

    // ---- Entrypoint binding ----
    let cache = DependencyInterfacePreparationCache::default();
    let entry = parse("pub from local import LocalReader as ForeignReader\n")?;
    let mut facade = checker("lib", loaves, &cache);
    facade.register_dependency_module_path_segments("local", vec!["local".into()]);
    facade.register_dependency_module_path_segments("relay", vec!["relay".into()]);
    let interface = match route {
        0 => None,
        1 => Some(provider.seal_current_module_dependency_interface(
            "local",
            source,
            crate::module::exported_symbols(source).into(),
            true,
        )),
        _ => Some(
            CheckedNamespaceInterface::from_checked("local", &["local".into()], source, provider)?
                .ok_or("missing stored reader namespace")?
                .installable()?,
        ),
    };
    if let Some(interface) = interface {
        facade.select_dependency_interfaces(vec![interface]);
    }
    facade
        .check_test_program_with_imports(&entry, &[("local", source), ("relay", relay)])
        .map_err(|errors| format!("reader facade route {route}: {errors:?}"))?;

    // ---- Fresh and stored declaration facts ----
    let capsule = reader_publication(source, provider)?;
    let reopened = crate::library_publication::ModulePublication::from_bytes(&capsule.to_bytes()?)?;
    let bindings = collect_checked_public_exports(&entry, &facade);
    let candidates = bindings
        .iter()
        .filter(|export| export.name == "ForeignReader")
        .collect::<Vec<_>>();
    let mut lost = Vec::new();
    for (state, publication) in [("fresh", &capsule), ("restored", &reopened)] {
        let declaration = publication
            .exports
            .iter()
            .find(|export| export.name == "LocalReader")
            .ok_or("missing reader export")?;
        assert_eq!(
            declaration
                .identity
                .type_origins
                .get("IoError")
                .ok_or("missing declaring origin")?
                .provider
                .name,
            "base"
        );
        let projected = declaration.projected_through_reexport("ForeignReader", &candidates);
        if !Arc::ptr_eq(&projected.identity.type_origins, &declaration.identity.type_origins) {
            lost.push(format!(
                "re-export route {route} {state}: declaring IoError origin {:?}; projected origin {:?}",
                declaration.identity.type_origins.get("IoError"),
                projected.identity.type_origins.get("IoError"),
            ));
            continue;
        }
        let replay = CheckedExportReplay::from_checked("application", "0.1.0", &projected)?;
        for export in [projected, replay.to_checked()?] {
            let manifest = LibraryManifest::from_checked_exports("application", "0.1.0", &[export]);
            let manifest = LibraryManifest::decode_checked_receipt(&manifest.encode_checked_receipt()?)?;
            let method = manifest
                .exports
                .classes
                .first()
                .and_then(|class| class.methods.first())
                .ok_or("missing exported reader method")?;
            let error = match &method.return_type {
                TypeRef::Applied { args, .. } => args.get(1).ok_or("missing error argument")?,
                other => return Err(format!("missing Result: {other:?}").into()),
            };
            let TypeRef::Named {
                origin: Some(origin), ..
            } = error
            else {
                return Err(format!("re-export route {route} lost its foreign origin: {error:?}").into());
            };
            assert_eq!(origin.provider.name, "base");
            assert_eq!(origin.canonical.declaration_name, "IoError");

            // ---- Downstream nominal inference ----
            let directory = tempfile::tempdir()?;
            let application = installed(directory.path(), &manifest)?;
            let mut dependencies = loaves.entries().cloned().collect::<Vec<_>>();
            dependencies.push(application);
            let mut downstream = TypeChecker::new();
            downstream.set_loaves(Arc::new(LoafIndex::new(dependencies)?));
            let program = parse(
                "from pub::application import ForeignReader\nfrom pub::base import IoError as ExpectedError\n\ndef accept[T](result: Result[T, ExpectedError]) -> Result[T, str]:\n    match result:\n        Ok(value) => return Ok(value)\n        Err(error) => return Err(error.message())\n\ndef main() -> Result[None, str]:\n    count = accept(ForeignReader().read())?\n    return Ok(None)\n",
            )?;
            downstream
                .check_test_program(&program)
                .map_err(|errors| format!("published reader route {route}: {errors:?}"))?;
            assert!(downstream.symbols.lookup("IoError").is_none());
        }
    }
    if !lost.is_empty() {
        return Err(lost.join("; ").into());
    }
    Ok(())
}

/// Capture exactly the source-owned facts whose typed stored route must preserve the reader's foreign origins.
fn reader_publication(
    source: &crate::ast::Program,
    provider: &TypeChecker,
) -> TestResult<crate::library_publication::ModulePublication> {
    use crate::library_exports::collect_checked_public_exports;

    let exports = collect_checked_public_exports(source, provider);
    let export_origins = Arc::clone(&exports.first().ok_or("missing reader export")?.identity.type_origins);
    Ok(crate::library_publication::ModulePublication {
        package: "application".into(),
        module_path: vec!["local".into()],
        exports: exports.into(),
        export_origins,
        api: crate::api_metadata::collect_checked_api_metadata(source, provider, vec!["local".into()]),
        aliases: crate::api_metadata::collect_checked_api_alias_metadata(source, vec!["local".into()]),
        registries: crate::registry_metadata::CheckedRegistryMetadataModule {
            module_path: vec!["local".into()],
            registries: Vec::new(),
            entries: Vec::new(),
        },
        registry_types: Vec::new(),
        made_private_types: Vec::new(),
        operations: Vec::new(),
        capabilities: Vec::new(),
        native_queries: Default::default(),
        native_meanings: Vec::new(),
        public_native: Default::default(),
        program_entry: None,
    })
}

/// Aliases settle their own bindings, never the unbound short name; nominal mismatches identify both owners.
fn check_unbound_and_mismatch(case: &CollisionCase, loaves: &Arc<LoafIndex>) -> TestResult {
    let cache = DependencyInterfacePreparationCache::default();
    let channel = parse(case.local)?;
    let imports = "from channel import Envelope as Local\nfrom pub::shapes import Envelope as Foreign\n";
    let use_site = if matches!(case.name, "function" | "const") {
        "\ndef lost() -> None:\n    value = Envelope\n"
    } else {
        "\ndef lost(value: Envelope) -> None:\n    pass\n"
    };
    let source = parse(&format!("{imports}{use_site}"))?;
    let mut unbound = checker("unbound", loaves, &cache);
    let errors = unbound
        .check_test_program_with_imports(&source, &[("channel", &channel)])
        .err()
        .ok_or("an unbound short name was accepted")?;
    assert!(
        errors.iter().any(|error| error
            .notes()
            .iter()
            .any(|note| note.contains("application.channel.Envelope"))
            && error.notes().iter().any(|note| note.contains("shapes.lib.Envelope"))),
        "{}: {errors:?}",
        case.name
    );
    if matches!(case.name, "model" | "class" | "enum" | "newtype") {
        let source = parse(
            "from channel import Envelope\nfrom pub::shapes import Envelope as Foreign\n\ndef require(value: Envelope) -> None:\n    pass\n\ndef wrong(value: Foreign) -> Envelope:\n    require(value)\n    return value\n",
        )?;
        let mut mismatched = checker("mismatched", loaves, &cache);
        let errors = mismatched
            .check_test_program_with_imports(&source, &[("channel", &channel)])
            .err()
            .ok_or("different nominal declarations were accepted")?;
        let mismatches = errors.iter().filter(|error| error.message.contains("type mismatch"));
        let mut count = 0;
        for error in mismatches {
            assert!(
                error.message.contains("application.channel.Envelope") && error.message.contains("shapes.lib.Envelope"),
                "{error:?}"
            );
            count += 1;
        }
        assert_eq!(count, 2, "argument and return mismatches: {errors:?}");
    }
    Ok(())
}

/// A signature imports a nominal through a facade in its own import cycle, before that facade is collected.
/// Both collection orders keep the declaration's identity; a declared type parameter with that spelling stays generic.
fn cyclic_facade_signatures_keep_declared_types() -> TestResult {
    use crate::ast::ImportPath;
    use crate::symbols::{ResolvedType, SymbolKind};

    // ---- Source signatures and their cyclic facade ----
    let provider = parse(concat!(
        "from facade import ViewHistory\n\n",
        "pub model History:\n    pub head: int\n\n",
        "pub def consume(histories: Borrowed[dict[str, ViewHistory]]) -> int:\n    return len(histories)\n\n",
        "pub def keep[ViewHistory](history: ViewHistory) -> ViewHistory:\n    return history\n",
    ))?;
    let facade = parse("pub from provider import History as ViewHistory, consume, keep\n")?;
    let source = parse("from facade import consume\n")?;
    let loaves = Arc::new(LoafIndex::default());
    let path = ImportPath::simple(vec!["provider".into()]);

    // ---- Each declaration collection order ----
    for reverse in [false, true] {
        let cache = DependencyInterfacePreparationCache::default();
        let mut dependencies = vec![("provider", &provider), ("facade", &facade)];
        if reverse {
            dependencies.reverse();
        }
        let mut reader = checker("consumer", &loaves, &cache);
        reader.register_dependency_module_path_segments("provider", vec!["provider".into()]);
        reader.register_dependency_module_path_segments("facade", vec!["facade".into()]);
        reader
            .check_test_program_with_imports(&source, &dependencies)
            .map_err(|errors| format!("cyclic facade (reverse={reverse}): {errors:?}"))?;
        let selected = reader
            .dependency_member_resolution(&path, "History")
            .ok_or("missing history declaration")?;
        let carrier = incan_semantics_core::body_ir::nominal_carrier_key(&selected.identity)
            .ok_or("history declaration has no nominal carrier")?;
        let expected = ResolvedType::Ref(Box::new(ResolvedType::builtin_generic(
            incan_lang::lang::types::collections::CollectionTypeId::Dict,
            vec![ResolvedType::Str, ResolvedType::Named(carrier)],
        )));
        let Some(SymbolKind::Function(consume)) = reader.dependency_member_symbol_for_path(&path, "consume") else {
            return Err("missing consume signature".into());
        };
        assert_eq!(consume.params[0].ty, expected, "reverse={reverse}");
        let Some(SymbolKind::Function(keep)) = reader.dependency_member_symbol_for_path(&path, "keep") else {
            return Err("missing generic keep signature".into());
        };
        assert_eq!(keep.params[0].ty, ResolvedType::TypeVar("ViewHistory".into()));
        assert_eq!(keep.return_type, keep.params[0].ty);
    }
    Ok(())
}
