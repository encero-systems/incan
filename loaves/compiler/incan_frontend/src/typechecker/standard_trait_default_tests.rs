use super::TypeChecker;
use crate::ast::Program;

/// Parse a source module without changing its declarations or depending on a published standard library.
fn program(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| std::io::Error::other(format!("{errors:?}")))?)
}

/// A standard-library trait default unwraps a sibling default's closed result with `?`, as a program's does (#3153).
#[test]
fn standard_trait_default_unwraps_a_sibling_default_result() -> Result<(), Box<dyn std::error::Error>> {
    let source = "pub trait ValueReading:\n    def aaa(mut self) -> Result[int, str]:\n        return Ok(1)\n\n    def bbb(mut self) -> Result[int, str]:\n        return Ok(self.aaa()? + 1)\n";
    let parsed = program(source)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["std".to_string(), "probe".to_string()]));
    let checked = checker.check_test_program(&parsed);
    assert!(checked.is_ok(), "standard trait default refused: {checked:?}");
    Ok(())
}

/// A checked `Callable` imported from the package being built must retain its signature argument before publication.
#[test]
fn a_standard_package_owns_its_callable_signature_before_publication() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::lang::{callables, standard_packages::standard_package_namespace_policy};
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

    let standard: Vec<_> = callables::MODULE_PATH.iter().copied().map(str::to_owned).collect();
    let physical = standard[1..].to_vec();
    let source = CanonicalSymbolId::module_declaration(
        physical.clone(),
        callables::NAME,
        SemanticSourceTargetKind::Trait,
        HirSourceSpan::new(1, 2),
    );
    let mut published = source.clone();
    published.origin = SymbolOrigin::Package {
        library: callables::PACKAGE.to_owned(),
        module_path: physical.clone(),
    };

    let mut checker = TypeChecker::new();
    checker.set_own_standard_package(
        standard_package_namespace_policy(callables::PACKAGE).ok_or("missing package policy")?,
    );
    for selected in [&source, &published] {
        let (owner, name) = checker
            .canonical_trait_source_target(selected)
            .ok_or("missing bound owner")?;
        assert_eq!(owner, standard);
        assert!(checker.is_callable_trait(&owner, &name));
    }

    published.origin = SymbolOrigin::Package {
        library: "outside".to_owned(),
        module_path: physical,
    };
    let (owner, name) = checker
        .canonical_trait_source_target(&published)
        .ok_or("missing nonstandard bound owner")?;
    assert!(!checker.is_callable_trait(&owner, &name));
    Ok(())
}

/// Probing an adopted trait for a generated enum member must leave the published nominal map identical to a restored
/// body that never enters the probe. An actual declared method still resolves through the standard package.
#[test]
fn absent_standard_trait_method_preserves_checked_nominal_scope() -> Result<(), Box<dyn std::error::Error>> {
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;

    let equality = incan_lang::lang::traits::as_str(incan_lang::lang::traits::TraitId::Eq);
    let package = "std/primitives";
    let path = vec!["derives".to_owned(), "comparison".to_owned()];
    let declarations = program(&format!(
        "pub trait {equality}:\n    def __eq__(self, other: Self) -> bool: ...\n"
    ))?;
    let mut provider = TypeChecker::new();
    provider.set_current_package_identity(Some(package.into()));
    provider.set_current_module_path(Some(path.clone()));
    provider
        .check_test_program(&declarations)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&declarations, &provider);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![collect_checked_api_metadata(&declarations, &provider, path.clone())],
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new(package, "0.6.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports(package, &api, &[(path, exports)])?;
    manifest.contract_metadata.api = Some(api);
    let directory = tempfile::tempdir()?;
    manifest.write_checked_interface(
        &directory
            .path()
            .join(format!("{}.incnlib", incan_loaf_names::artifact_stem(package))),
    )?;
    let entry = LoafIndex::standard(package, directory.path())?;
    let mut consumer = TypeChecker::new();
    consumer.set_loaves(std::sync::Arc::new(LoafIndex::new([entry])?));
    let initial = consumer.checked_nominal_type_identities();
    let span = crate::ast::Span::new(4, 16);
    assert!(
        consumer
            .trait_method_info_resolved(equality, "from_value", span)
            .is_none()
    );
    assert_eq!(consumer.checked_nominal_type_identities(), initial);
    assert!(consumer.trait_method_info_resolved(equality, "__eq__", span).is_some());
    Ok(())
}

/// In a standard-library trait default, a call on `self` of a method the trait declares, magic or not, is typed by that
/// declaration, and so is a name bound from its result, as in a program's trait (#3894).
#[test]
fn standard_trait_default_calls_on_self_are_typed_by_the_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let source = "pub trait Source[T]:\n    def __next__(mut self) -> Option[T]: ...\n\n    def first(mut self) -> Option[T]:\n        match self.__next__():\n            Some(item) => return Some(item)\n            None => return None\n\n    def fold[U](mut self, init: U, f: Callable[(U, T) -> U]) -> U:\n        mut acc = init.clone()\n        while true:\n            match self.__next__():\n                Some(item) =>\n                    acc = f(acc, item)\n                None => return acc\n\n    def reduce[U](mut self, init: U, f: Callable[(U, T) -> U]) -> U:\n        return self.fold(init, f)\n";
    let parsed = program(source)?;
    let mut checker = TypeChecker::new();
    let directory = tempfile::tempdir()?;
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    checker.set_current_module_path(Some(vec!["std".to_string(), "probe".to_string()]));
    let checked = checker.check_test_program(&parsed);
    assert!(checked.is_ok(), "standard trait default refused: {checked:?}");
    let mut spans = Vec::new();
    for expression in ["self.__next__()", "self.fold(init, f)"] {
        spans.extend(
            source
                .match_indices(expression)
                .map(|(start, _)| (start, start + expression.len())),
        );
    }
    for (context, offset) in [
        ("return Some(item)", "return Some(".len()),
        ("f(acc, item)", "f(acc, ".len()),
    ] {
        let start = source.find(context).ok_or("the item read")? + offset;
        spans.push((start, start + "item".len()));
    }
    assert_eq!(spans.len(), 5);
    for (start, end) in spans {
        let recorded = checker.type_info.expr_type(crate::ast::Span::new(start, end));
        assert!(
            recorded.is_some_and(|ty| !matches!(ty, super::ResolvedType::Unknown)),
            "`{}` is typed: {recorded:?}",
            &source[start..end]
        );
    }
    Ok(())
}

/// The lowering index selects the adopter's identity when an earlier lexical alias names that same declaration.
/// The published default must exist under both the generated owner and the exact positional fallback.
#[test]
fn adopted_default_uses_canonical_owner_through_aliases() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ast::Span;
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

    let module = vec!["defaults".to_owned()];
    let owner = CanonicalSymbolId::module_declaration(
        module.clone(),
        "ZOwner",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(1, 8),
    );
    let trait_identity = CanonicalSymbolId::module_declaration(
        module.clone(),
        "Factory",
        SemanticSourceTargetKind::Trait,
        HirSourceSpan::new(10, 20),
    );
    let method = CanonicalSymbolId::module_declaration(
        module,
        "create",
        SemanticSourceTargetKind::Method,
        HirSourceSpan::new(20, 25),
    );
    let mut selected = owner.clone();
    selected.kind = SemanticSourceTargetKind::Method;
    selected.declaration_name = "create".into();
    let span = Span::new(70, 80);
    let mut checked = super::TypeCheckInfo::default();
    checked
        .declarations
        .named_type_identities
        .insert("Alias".into(), owner.clone());
    checked
        .declarations
        .named_type_identities
        .insert("ZOwner".into(), owner.clone());
    checked.declarations.body_ir_trait_adoptions.insert(
        "ZOwner".into(),
        vec![super::type_info::BodyIrCheckedTraitAdoption {
            trait_identity,
            arguments: Vec::new(),
            methods: Some(vec![method.clone()]),
            fields: Vec::new(),
            span: Span::new(3, 5),
        }],
    );
    checked.traits.default_method_identities.insert(method.clone());
    checked.record_resolved_identity(span, selected.clone());
    checked.publish_adopted_defaults();
    assert_eq!(checked.resolved_adopted_default_identity(span), Some(&method));
    checked
        .calls
        .compiler_generated_member_identities
        .insert(selected, owner);
    assert_eq!(checked.resolved_adopted_default_identity(span), Some(&method));
    Ok(())
}

/// A root-qualified import records the declaring trait, so an Error adopter exported by a standard package keeps
/// the same Error requirement as its consumer's prelude, including through an exported generic bound on the alias.
/// The lexical `loaf` root is not part of that declaration.
#[test]
fn a_root_imported_error_adoption_keeps_its_declaring_module() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lang::lang::standard_packages::standard_package_namespace_policy;

    let errors = program("pub trait Error:\n    def message(self) -> str: ...\n")?;
    let source = program(
        "from loaf.primitives.errors import Error as Failure\n\npub model IoFailure with Failure:\n    def message(self) -> str:\n        return \"failed\"\n\npub def describe[T with Failure](value: T) -> str:\n    return value.message()\n",
    )?;
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("std/primitives".into()));
    checker.set_own_standard_package(
        standard_package_namespace_policy("std/primitives").ok_or("primitive package policy")?,
    );
    checker.set_current_module_path(Some(vec!["primitives".into(), "io".into()]));
    checker.register_dependency_module_path_segments("primitives_errors", vec!["primitives".into(), "errors".into()]);
    checker
        .check_test_program_with_imports(&source, &[("primitives_errors", &errors)])
        .map_err(|errors| format!("{errors:?}"))?;
    let (_, adoptions) = checker
        .semantic_type_params_and_adoptions("IoFailure")
        .ok_or("missing error adopter")?;
    let adoption = adoptions.first().ok_or("missing Error adoption")?;
    assert_eq!(
        adoption.module_path.as_deref(),
        Some(["std".into(), "primitives".into(), "errors".into()].as_slice())
    );
    assert!(checker.adoption_names_trait(adoption, "Error"));
    imported_error_adopter_displays(&errors, &source, &checker)?;
    Ok(())
}

/// Publish the two physical modules, as the standard package does, then check display and an aliased generic bound at a
/// consumer boundary.
fn imported_error_adopter_displays(
    errors: &Program,
    source: &Program,
    provider: &TypeChecker,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;

    let package = "std/primitives";
    let error_path = vec!["primitives".to_owned(), "errors".to_owned()];
    let io_path = vec!["primitives".to_owned(), "io".to_owned()];
    let mut traits = TypeChecker::new();
    traits.set_current_package_identity(Some(package.into()));
    traits.set_current_module_path(Some(error_path.clone()));
    traits
        .check_test_program(errors)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![
            collect_checked_api_metadata(errors, &traits, error_path.clone()),
            collect_checked_api_metadata(source, provider, io_path.clone()),
        ],
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new(package, "0.6.0");
    manifest.contract_metadata.identity_graph.extend_checked_api_exports(
        package,
        &api,
        &[
            (error_path, collect_checked_public_exports(errors, &traits)),
            (io_path, collect_checked_public_exports(source, provider)),
        ],
    )?;
    manifest.contract_metadata.api = Some(api);
    let directory = tempfile::tempdir()?;
    manifest.write_checked_interface(
        &directory
            .path()
            .join(format!("{}.incnlib", incan_loaf_names::artifact_stem(package),)),
    )?;
    let mut consumer = TypeChecker::new();
    consumer.set_loaves(std::sync::Arc::new(LoafIndex::new([LoafIndex::standard(
        package,
        directory.path(),
    )?])?));
    let consumer_source = program(
        "from std.primitives.io import IoFailure, describe\n\ndef text(value: IoFailure) -> str:\n    println(value)\n    return str(value) + f\"{value}\" + describe(value)\n",
    )?;
    consumer
        .check_test_program(&consumer_source)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
}

/// Imported adoptions meet their declaring generic bound through aliases and re-exports, but not a namesake trait.
#[test]
fn imported_trait_adoptions_satisfy_their_declaring_generic_bound() -> Result<(), Box<dyn std::error::Error>> {
    let contracts = program(
        "pub trait Lookup:\n    def read(self) -> int: ...\n\npub def resolve[T with Lookup](value: T) -> int:\n    return value.read()\n",
    )?;
    let facade = program("pub from contracts import Lookup as Exported\n")?;
    let other = program("pub trait Lookup:\n    def read(self) -> int: ...\n")?;
    let consumer = program(
        "from readers import Reader\nfrom contracts import resolve\n\ndef main() -> int:\n    return resolve(Reader())\n",
    )?;
    let mut refused = Vec::new();
    for (import, adopted, accepts) in [
        ("from contracts import Lookup", "Lookup", true),
        ("from contracts import Lookup as Reading", "Reading", true),
        ("from facade import Exported as Reading", "Reading", true),
        ("from other import Lookup", "Lookup", false),
    ] {
        let readers = program(&format!(
            "{import}\n\npub model Reader with {adopted}:\n    def read(self) -> int:\n        return 1\n",
        ))?;
        let dependencies = [
            ("contracts", &contracts),
            ("facade", &facade),
            ("other", &other),
            ("readers", &readers),
        ];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["consumer".into()]));
        for (name, _) in dependencies {
            checker.register_dependency_module_path_segments(name, vec![name.into()]);
        }
        match checker.check_test_program_with_imports(&consumer, &dependencies) {
            Ok(()) if !accepts => refused.push(format!("{import}: a different trait satisfied the bound")),
            Err(errors) if accepts => refused.push(format!("{import}: {errors:?}")),
            Err(errors) => {
                assert_eq!(errors.len(), 1, "{import}: {errors:?}");
                assert!(errors[0].message.contains("Call to 'resolve' violates generic bound"));
            }
            Ok(()) => {}
        }
    }
    assert!(refused.is_empty(), "imported adoptions refused: {refused:#?}");
    Ok(())
}
