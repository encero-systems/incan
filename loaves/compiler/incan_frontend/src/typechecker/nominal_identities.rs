//! One current nominal publication, governed by the mutation owners' revisions and released after checking.

#[cfg(test)]
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_lang::lang::surface::types as surface_types;
#[cfg(test)]
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::write_rust_type_with_nominal_names;

use super::{CheckingNominalScope, TypeChecker, split_canonical_public_library_type_name};
use crate::symbols::{ResolvedType, diagnostic_nominal_name, render_rust_arg_with_nominal_names};

impl TypeChecker {
    /// Render a checked type with descriptor spellings and the declarations retained for its nominal types, each
    /// written with its module where its name alone names another declaration here (see
    /// [`Self::diagnostic_shadowed_module`]).
    pub(super) fn diagnostic_type(&self, ty: &ResolvedType) -> String {
        ty.for_module_diagnostic(
            &self.type_info.declarations.named_type_identities,
            &|name| self.diagnostic_provider_type_name(name),
            &|name| self.diagnostic_shadowed_module(name),
            false,
        )
        .to_string()
    }

    /// The name a diagnostic gives the nominal type `key`, as [`Self::diagnostic_type`] writes it: `parts.Lookup` for
    /// the enum `Lookup` of `parts` in a module that declares its own `Lookup`, and never the checker's carrier key.
    pub(super) fn diagnostic_nominal_type(&self, key: &str) -> String {
        self.diagnostic_type(&ResolvedType::Named(key.to_owned()))
    }

    /// The module of the declaration behind the nominal key `key`, where the declaration's name binds another
    /// declaration in the module being checked, or `None` where it names this one or nothing here.
    ///
    /// A diagnostic then writes the type as `module.Name`: a consumer that declares its own `Meters` and binds a
    /// `Meters` of `parts` reads "expected 'Meters', found 'parts.Meters'", never two types that print alike.
    fn diagnostic_shadowed_module(&self, key: &str) -> Option<String> {
        use incan_semantics_core::body_ir::NominalLookup;
        let declaration = self.type_info.declarations.named_type_identities.binding(key)?;
        let module_path = match &declaration.origin {
            incan_semantics_core::SymbolOrigin::Module(path) => path,
            incan_semantics_core::SymbolOrigin::Package { module_path, .. } => module_path,
            _ => return None,
        };
        let here = self
            .symbols
            .lookup(&declaration.declaration_name)
            .and_then(|symbol| self.symbols.identity_of(symbol))?;
        (here.origin != declaration.origin && !module_path.is_empty()).then(|| module_path.join("."))
    }

    /// Render a call argument mismatch with enough provider qualification to distinguish two declarations.
    ///
    /// Short declaration names normally identify the types, including private names inside composite types.
    /// When both sides render alike, show their retained provider paths if the paths distinguish them, and else the
    /// parameter names, kinds and defaults of a Callable shape, which its types alone do not show.
    pub(super) fn diagnostic_argument_types(
        &self,
        expected: &ResolvedType,
        actual: &ResolvedType,
        expected_display: Option<&str>,
    ) -> (String, String) {
        let names = (
            expected_display.map_or_else(|| self.diagnostic_type(expected), str::to_owned),
            self.diagnostic_type(actual),
        );
        if names.0 == names.1 && expected != actual {
            let identities = &self.type_info.declarations.named_type_identities;
            let qualified = (
                expected.for_diagnostic(identities, None).to_string(),
                actual.for_diagnostic(identities, None).to_string(),
            );
            if qualified.0 != qualified.1 {
                return qualified;
            }
        }
        // Two Callable shapes whose types print alike differ in their parameter names, kinds or defaults.
        let signature = |ty: &'_ ResolvedType| ty.stored_callable_signature().unwrap_or(ty).clone();
        let (expected_signature, actual_signature) = (signature(expected), signature(actual));
        if matches!(expected_signature, ResolvedType::Function(..))
            && matches!(actual_signature, ResolvedType::Function(..))
            && expected_signature != actual_signature
            && self.diagnostic_type(&expected_signature) == self.diagnostic_type(&actual_signature)
        {
            return (
                self.diagnostic_callable_argument(expected, true),
                self.diagnostic_callable_argument(actual, true),
            );
        }
        names
    }

    /// Render a checked type as the program spells it, for a diagnostic that names it in code to write or in a trait
    /// instantiation (`Tag[int]`), with carriers named by their declarations.
    pub(super) fn diagnostic_source_type(&self, ty: &ResolvedType) -> String {
        ty.for_module_diagnostic(
            &self.type_info.declarations.named_type_identities,
            &|name| self.diagnostic_provider_type_name(name),
            &|name| self.diagnostic_shadowed_module(name),
            true,
        )
        .to_string()
    }

    /// Name the declaration behind a checked nominal key, without rendering type arguments or changing source aliases.
    pub(super) fn diagnostic_nominal_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.diagnostic_provider_type_name(name)
            .unwrap_or_else(|| diagnostic_nominal_name(name, &self.type_info.declarations.named_type_identities))
    }

    /// Name a private Loaf key or standard native carrier through its admitted surface declaration.
    fn diagnostic_provider_type_name(&self, key: &str) -> Option<&str> {
        if let Some(surface) = surface_types::from_runtime_rust_path(key) {
            return Some(surface_types::as_str(surface));
        }
        split_canonical_public_library_type_name(key)?;
        let declaration = self.public_library_type_identities.get(key)?.canonical.as_ref()?;
        Some(&declaration.declaration_name)
    }

    /// Keep a Rust signature's spelling while naming any checked nominal arguments by their declarations.
    pub(super) fn diagnostic_rust_type(&self, ty: &ResolvedType) -> String {
        render_rust_arg_with_nominal_names(ty, Some(&|name| self.diagnostic_nominal_name(name)))
    }

    /// Render a retained Rust type spelling whose checked arguments have already been projected into Rust syntax.
    pub(super) fn diagnostic_rust_syntax(&self, path: &str) -> String {
        std::fmt::from_fn(|f| write_rust_type_with_nominal_names(f, path, &|name| self.diagnostic_nominal_name(name)))
            .to_string()
    }

    /// Share the current nominal scope only while its mutation-owned inputs match; release a stale snapshot before
    /// collecting its replacement so the checker retains no historical publication during allocation.
    pub(super) fn checked_nominal_type_identities(&self) -> Arc<incan_semantics_core::body_ir::IdentityScope> {
        if let Some(identities) = self.checked_body_nominal_scope() {
            return identities;
        }
        self.clear_nominal_identity_cache();
        let identities = Arc::new(self.collect_checked_nominal_scope());
        self.checking_nominal_scope.replace(Some(CheckingNominalScope {
            identities: Arc::clone(&identities),
            inputs: self.nominal_scope_inputs(),
        }));
        identities
    }

    /// Transfer the valid snapshot into checked facts and release checker-only references. Outstanding readers
    /// share the immutable dependency base; only module-local changes can need a copy.
    pub(super) fn take_checked_nominal_type_identities(&mut self) -> incan_semantics_core::body_ir::IdentityScope {
        let identities = self.checked_nominal_type_identities();
        self.clear_nominal_identity_cache();
        match Arc::try_unwrap(identities) {
            Ok(identities) => identities,
            Err(identities) => identities.as_ref().clone(),
        }
    }

    /// Release checker-only publications on both successful and refused checks before any later stage runs. Checked
    /// declaration facts and declaration-owned scopes are independent and remain available to their consumers.
    pub(super) fn clear_nominal_identity_cache(&self) {
        self.checking_nominal_scope.replace(None);
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, BTreeMap, CanonicalSymbolId, TypeChecker};
    use crate::ast::{Program, Span};
    use crate::symbols::{ResolvedType, ScopeKind, Symbol, SymbolKind, TypeInfo};
    use crate::typechecker::nominal_names::DeclarationScope;
    use crate::typechecker::{PublicLibraryTypeIdentity, TypeAliasTarget};
    use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind};

    /// Keep a private provider key out of nested bound arguments while retaining builtin descriptor spelling.
    #[test]
    fn diagnostics_name_nested_provider_types() {
        let mut checker = TypeChecker::new();
        let key = "pub::paths::internal::Path";
        let declaration = CanonicalSymbolId::module_declaration(
            vec!["internal".into()],
            "Path",
            SemanticSourceTargetKind::Newtype,
            HirSourceSpan::new(0, 4),
        );
        checker.public_library_type_identities.insert(
            key.into(),
            PublicLibraryTypeIdentity {
                dependency_key: "paths".into(),
                source_path: vec!["internal".into(), "Path".into()],
                canonical: Some(declaration),
                selected_provider: None,
            },
        );
        let ty = ResolvedType::Generic(
            "List".into(),
            vec![ResolvedType::Tuple(vec![
                ResolvedType::Named(key.into()),
                ResolvedType::Int,
            ])],
        );
        assert_eq!(checker.diagnostic_type(&ty), "List[(Path, Int)]");
        assert_eq!(checker.diagnostic_source_type(&ty), "list[(Path, int)]");
    }

    /// Parse the same source form accepted by an ordinary multi-module check.
    fn program(source: &str) -> Result<Program, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    }

    /// Compare the memo with a computation that neither reads nor populates either cache.
    fn assert_fresh(checker: &TypeChecker) {
        let fresh = crate::typechecker::nominal_scope_tests::fresh_scope(checker);
        assert_eq!(checker.checked_nominal_type_identities().as_ref(), &fresh);
    }

    /// Two module snapshots borrow the same dependency payloads; local shadows and changed providers remain
    /// independent and every ordered reader sees the original flat-map meaning and binary representation.
    fn assert_shared_dependency_scopes() -> Result<(), Box<dyn std::error::Error>> {
        use crate::typechecker::public_library_types::LibraryTypeRows;
        use incan_semantics_core::body_ir::nominal_carrier_key;

        // ---- Separate module snapshots retain one immutable dependency scope ----
        let identity = CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            "Item",
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 4),
        );
        let mut builder = LibraryTypeRows::default();
        builder.install(
            "Item".into(),
            PublicLibraryTypeIdentity::new("provider", &["Item".into()]).with_canonical(Some(identity.clone())),
        );
        let base = Arc::new(builder.into_base());
        let pool = crate::typechecker::NominalNamePool::default();
        let mut first = TypeChecker::new();
        first.set_nominal_name_pool(pool.clone());
        first.public_library_type_identities.install_base(Arc::clone(&base));
        let mut second = TypeChecker::new();
        second.set_nominal_name_pool(pool);
        second.public_library_type_identities.install_base(base);
        let common = CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            "Common",
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(10, 14),
        );
        for checker in [&mut first, &mut second] {
            checker.public_library_type_identities.insert(
                "Common".into(),
                PublicLibraryTypeIdentity::new("provider", &["Common".into()]).with_canonical(Some(common.clone())),
            );
        }
        let original = first.checked_nominal_type_identities();
        let other = second.checked_nominal_type_identities();
        assert!(std::ptr::eq(
            original.get("Item").ok_or("first Item")?,
            other.get("Item").ok_or("second Item")?
        ));
        assert!(std::ptr::eq(
            original.get("Common").ok_or("first Common")?,
            other.get("Common").ok_or("second Common")?
        ));
        let carrier = nominal_carrier_key(&identity).ok_or("carrier key")?;
        assert!(std::ptr::eq(
            original.get(&carrier).ok_or("first carrier")?,
            other.get(&carrier).ok_or("second carrier")?
        ));

        first.type_info.declarations.named_type_identities = first.take_checked_nominal_type_identities();
        second.type_info.declarations.named_type_identities = second.take_checked_nominal_type_identities();
        assert!(std::ptr::eq(
            first
                .type_info
                .declarations
                .named_type_identities
                .get("Item")
                .ok_or("published first")?,
            second
                .type_info
                .declarations
                .named_type_identities
                .get("Item")
                .ok_or("published second")?,
        ));

        // ---- Local shadows, removals and changed providers leave earlier snapshots intact ----
        let mut shadow = identity.clone();
        shadow.declaration_name = "Local".into();
        first
            .public_library_type_identities
            .get_mut("Item")
            .ok_or("shadow binding")?
            .canonical = Some(shadow.clone());
        let shadowed = first.checked_nominal_type_identities();
        assert_eq!(shadowed.get("Item"), Some(&shadow));
        assert_eq!(original.get("Item"), Some(&identity));
        assert_eq!(second.checked_nominal_type_identities().get("Item"), Some(&identity));
        assert!(
            shadowed.get(&carrier).is_none(),
            "a removed provider leaves no stale carrier"
        );
        first.public_library_type_identities.remove("Item");
        first.public_library_type_identities.remove("Common");
        assert!(first.checked_nominal_type_identities().is_empty());
        second
            .public_library_type_identities
            .get_mut("Item")
            .ok_or("changed provider")?
            .canonical = Some(shadow);

        // ---- Concrete old-map readers and the shared readers agree on every visible value ----
        for checker in [&first, &second] {
            assert_flat_nominal_readers(checker)?;
        }
        Ok(())
    }

    /// Compare lookup, ownership, diagnostic and wire readers against the independent full-map oracle.
    fn assert_flat_nominal_readers(checker: &TypeChecker) -> Result<(), Box<dyn std::error::Error>> {
        use crate::typechecker::ownership_contracts::projection::{
            checked_nominal_identity_in, same_checked_value_type_in,
        };
        assert_fresh(checker);
        let fresh = crate::typechecker::nominal_scope_tests::fresh_scope(checker);
        let shared = checker.checked_nominal_type_identities();
        assert!(shared.iter().eq(fresh.iter()));
        assert_eq!(postcard::to_stdvec(shared.as_ref())?, postcard::to_stdvec(&fresh)?);
        for name in fresh.keys().chain(["Item".to_owned(), "Local".to_owned()].iter()) {
            assert_eq!(
                checked_nominal_identity_in(shared.as_ref(), name),
                checked_nominal_identity_in(&fresh, name)
            );
            let actual = ResolvedType::Named(name.clone());
            let expected = ResolvedType::Named("Local".into());
            assert_eq!(
                same_checked_value_type_in(shared.as_ref(), &actual, &expected),
                same_checked_value_type_in(&fresh, &actual, &expected)
            );
            assert_eq!(
                actual.for_diagnostic(shared.as_ref(), None).to_string(),
                actual.for_diagnostic(&fresh, None).to_string()
            );
        }
        Ok(())
    }

    /// Rechecking a consumer against an edited source provider observes both the new owner and field contract.
    fn assert_imported_provider_edits() -> Result<(), String> {
        let consumer = program("from provider import Item\n\ndef read(item: Item) -> int:\n    return item.value\n")?;
        let mut owners = Vec::new();
        for (prefix, field_type, accepted) in [("", "int", true), ("# edited provider\n", "str", false)] {
            let provider = program(&format!("{prefix}pub model Item:\n    pub value: {field_type}\n"))?;
            let mut checker = TypeChecker::new();
            checker.import_module(&provider, "provider");
            let result = checker.check_test_program(&consumer);
            assert_eq!(result.is_ok(), accepted, "provider field {field_type}: {result:?}");
            assert_fresh(&checker);
            owners.push(
                checker
                    .checked_nominal_type_identities()
                    .get("Item")
                    .ok_or("consumer lost its imported owner")?
                    .clone(),
            );
        }
        assert_ne!(
            owners[0], owners[1],
            "the consumer must retain the edited provider's declaration"
        );
        Ok(())
    }

    /// Dependency interface restoration, same-spelled declarations and alias imports retain fresh-computation maps.
    #[test]
    fn nominal_cache_matches_fresh_across_modules() -> Result<(), String> {
        assert_shared_dependency_scopes().map_err(|error| format!("shared dependency scopes: {error}"))?;
        assert_imported_provider_edits()?;
        assert_source_signature_edits()?;
        assert_body_digest_edits()?;
        let left = program("pub model Left:\n    pub value: int\n\npub type Alias = Left\n")?;
        let right = program("from left import Alias\n\npub model Right:\n    pub value: Alias\n")?;
        let main =
            program("from right import Right\n\ndef read(value: Right) -> int:\n    return value.value.value\n")?;
        let mut checker = TypeChecker::new();
        checker.import_module(&left, "left");
        assert_fresh(&checker);
        let owner = checker
            .declaration_nominal_scopes
            .iter()
            .find(|(identity, _)| identity.declaration_name == "Left")
            .ok_or("missing declaring scope")?;
        assert!(
            checker
                .declaration_nominal_scopes
                .iter()
                .any(|(identity, scope)| { identity != owner.0 && Arc::ptr_eq(scope, owner.1) })
        );
        checker.import_module(&right, "right");
        assert_fresh(&checker);
        checker
            .check_test_program(&main)
            .map_err(|errors| format!("{errors:?}"))?;
        assert!(checker.checking_nominal_scope.borrow().is_none());
        let published = checker.type_info.declarations.named_type_identities.clone();
        assert_fresh(&checker);
        assert_eq!(checker.take_checked_nominal_type_identities(), published);
        assert!(checker.checking_nominal_scope.borrow().is_none());
        let refused = program("def wrong() -> int:\n    return \"wrong\"\n")?;
        assert!(checker.check_test_program(&refused).is_err());
        assert!(checker.checking_nominal_scope.borrow().is_none());
        Ok(())
    }

    /// Repeated reads share one fresh map across mutable aliases, dependency views, restored owners and lexical
    /// lookup changes; each nominal revision also releases the checker's earlier snapshot.
    #[test]
    fn nominal_cache_recomputes_once_per_input_generation() -> Result<(), String> {
        let mut checker = TypeChecker::new();
        let assert_generation = |checker: &TypeChecker| {
            assert_fresh(checker);
            let first = checker.checked_nominal_type_identities();
            assert!(Arc::ptr_eq(&first, &checker.checked_nominal_type_identities()));
        };
        assert_generation(&checker);
        let previous = Arc::downgrade(&checker.checked_nominal_type_identities());
        let id = checker.symbols.define(Symbol {
            name: "Alias".into(),
            kind: SymbolKind::Type(TypeInfo::TypeAlias),
            span: Span::new(0, 1),
            scope: 0,
        });
        assert_generation(&checker);
        assert!(previous.upgrade().is_none(), "the previous generation must be released");
        let identity = CanonicalSymbolId::module_declaration(
            vec!["provider".into()],
            "Item",
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 4),
        );
        checker.type_aliases.insert(
            "Alias".into(),
            TypeAliasTarget {
                type_params: vec![],
                target: ResolvedType::Named("Item".into()),
                nominal_identities: BTreeMap::from([("Item".into(), identity.clone())]),
            },
        );
        assert_generation(&checker);
        let saved = checker.type_aliases.clone();
        checker
            .type_aliases
            .get_mut("Alias")
            .ok_or("missing alias")?
            .nominal_identities
            .clear();
        assert_generation(&checker);
        checker.type_aliases = saved;
        assert_generation(&checker);
        checker.public_library_type_identities.insert(
            "Export".into(),
            PublicLibraryTypeIdentity {
                dependency_key: "provider".into(),
                source_path: vec!["Item".into()],
                canonical: Some(identity.clone()),
                selected_provider: None,
            },
        );
        assert_generation(&checker);
        let table = BTreeMap::from([("Item".into(), identity.clone())]);
        let scope = Arc::new(DeclarationScope::Published(Arc::new(table.into())));
        checker.declaration_nominal_scopes.insert(identity, Arc::clone(&scope));
        checker.retain_nominal_scope_carriers(scope.values());
        assert_generation(&checker);
        checker.symbols.get_mut(id).ok_or("missing symbol")?.kind = SymbolKind::Type(TypeInfo::TypeAlias);
        assert_generation(&checker);
        checker.symbols.begin_dependency_interface_bindings();
        assert_generation(&checker);
        checker.symbols.finish_dependency_interface_bindings();
        assert_generation(&checker);
        checker.symbols.enter_scope(ScopeKind::Block);
        assert_generation(&checker);
        checker.symbols.exit_scope();
        assert_generation(&checker);
        checker.symbols.restore_current_scope_binding("Alias", None);
        assert_generation(&checker);
        checker.public_library_type_identities.clear();
        assert_generation(&checker);
        Ok(())
    }
    /// Checked nominal body meaning ignores positions, while real type and literal edits remain observable.
    fn assert_body_digest_edits() -> Result<(), String> {
        let models = "model Item:\n    value: int\nmodel Other:\n    value: int\n";
        let function = "def read(item: Item) -> int:\n    return item.value\n";
        let digest = |source: &str| -> Result<_, String> {
            let program = program(source)?;
            let mut checker = TypeChecker::new();
            checker
                .check_test_program(&program)
                .map_err(|errors| format!("{errors:?}"))?;
            let operations = Default::default();
            let context = crate::body_ir::BodyIrContext {
                modules: crate::body_ir::ContextModules::default(),
                provider_operations: &operations,
                registry_package: None,
                library_package: None,
                include_inline_tests: false,
                stored_callable_contracts: None,
            };
            let mut module = crate::body_ir::build_body_ir_module(&program, &[], &checker.type_info, &context);
            let body = module
                .bodies
                .iter_mut()
                .find(|body| body.name == "read")
                .ok_or("missing read body")?;
            let native = body.named_type_identities.clone();
            let meaning =
                incan_semantics_core::semantic_digest::body_semantic_digest(body).map_err(|e| e.to_string())?;
            assert_eq!(
                native, body.named_type_identities,
                "digest must preserve executable carriers"
            );
            Ok((meaning, native))
        };
        let original = digest(&format!("{models}{function}"))?;
        for edited in [
            format!("# positions only\n{models}{function}"),
            format!("{function}{models}"),
        ] {
            let edited = digest(&edited)?;
            assert_eq!(original.0, edited.0);
            assert_ne!(
                original.1, edited.1,
                "native carriers still bind current source positions"
            );
        }
        assert_ne!(
            original.0,
            digest(&format!("{models}{}", function.replace("item: Item", "item: Other")))?.0
        );
        let with_literal = format!("{models}def read(item: Item) -> str:\n    return \"carrier@0..4\"\n");
        assert_ne!(
            digest(&with_literal)?.0,
            digest(&with_literal.replace("carrier@0..4", "carrier@10..14"))?.0
        );
        Ok(())
    }

    /// Header publication alone must separate nominal owners and overloads while ignoring comments and movement.
    fn assert_source_signature_edits() -> Result<(), String> {
        let source = "model Item:\n    value: int\n    def read(self) -> int:\n        return self.value\nmodel Other:\n    value: int\n    def read(self) -> int:\n        return self.value\ndef read(item: Item) -> int:\n    return item.value\ndef identity[T](value: T) -> T:\n    return value\ndef choose(value: int) -> int:\n    return value\ndef choose(value: str) -> str:\n    return value\n";
        let identities = |source: &str| -> Result<_, String> {
            let program = program(source)?;
            let mut checker = TypeChecker::new();
            checker.reset_program_check(&program, false);
            checker.collect_program_check_declarations(&program);
            checker.record_program_header_facts();
            checker.record_source_declaration_identities(&program);
            assert_eq!(checker.check_work().function_bodies, 0);
            assert_eq!(checker.check_work().method_bodies, 0);
            Ok(checker
                .type_info
                .declarations
                .source_identities
                .values()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>())
        };
        let original = identities(source)?;
        assert_eq!(
            original.len(),
            8,
            "two owner-qualified fields, two owner-qualified methods, two functions and two overloads"
        );
        assert_eq!(original, identities(&format!("# position-only edit\n\n{source}"))?);
        let split = source.find("def read(item:").ok_or("missing function boundary")?;
        assert_eq!(
            original,
            identities(&format!("{}{}", &source[split..], &source[..split]))?
        );
        assert_eq!(
            original,
            identities(&source.replace("identity[T](value: T) -> T", "identity[U](value: U) -> U"))?
        );
        assert_ne!(
            original,
            identities(&source.replace("read(item: Item)", "read(item: Other)"))?
        );
        Ok(())
    }
}
