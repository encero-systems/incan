//! Resolve published calls through retained source facade links and preserve their selected declaration facts.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::TypeChecker;
use super::calls::ResolvedCallSite;
use crate::ast::{CallArg, Declaration, Expr, ImportKind, ImportPath, Program, Span, Spanned, Type, Visibility};
use crate::diagnostics::CompileError;
use crate::symbols::{ResolvedType, SymbolKind};
use crate::typechecker::dependency_members::DependencyMemberDestination;
use crate::typechecker::type_info::BodyIrReexportCallInfo;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

/// One published callable and the checked identities of its complete exported overload set.
struct PublishedReexport {
    library: String,
    member: String,
    kind: SymbolKind,
    identities: Vec<Option<CanonicalSymbolId>>,
}

impl TypeChecker {
    /// Check a callable reached through a source facade with the declaring function's ordinary validator.
    /// A facade supplies a link, never a new signature or ownership policy. Every candidate must retain its
    /// published identity; inference, defaults, bounds and mutable arguments use the direct call's checker.
    #[allow(clippy::too_many_arguments)] // The call and its contextual result remain independent checker inputs.
    pub(in crate::typechecker::check_expr) fn check_source_reexport_call(
        &mut self,
        callee: &Spanned<Expr>,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        expected: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let Expr::Ident(name) = &callee.node else { return None };
        let target = self.source_reexport_target(name)?;
        if let SymbolKind::Function(signature) = &target.kind {
            let [Some(canonical)] = target.identities.as_slice() else {
                self.errors.push(self.reexport_call_error(name, &target, callee.span));
                return Some(ResolvedType::Unknown);
            };
            if canonical.kind != SemanticSourceTargetKind::Function
                || !matches!(canonical.origin, SymbolOrigin::Package { .. })
            {
                self.errors.push(self.reexport_call_error(name, &target, callee.span));
                return Some(ResolvedType::Unknown);
            }
            self.type_info.record_resolved_identity(callee.span, canonical.clone());
            let errors_before = self.errors.len();
            let result = self.check_selected_function_call(
                name,
                signature,
                ResolvedCallSite {
                    callee_span: Some(callee.span),
                    type_args,
                    args,
                    span,
                    expected_return_ty: expected,
                },
            );
            if self.errors.len() == errors_before {
                self.type_info.calls.body_ir_reexport_calls.insert(
                    span,
                    BodyIrReexportCallInfo {
                        canonical: canonical.clone(),
                        parameters: signature.params.clone(),
                    },
                );
            }
            return Some(result);
        }
        let SymbolKind::FunctionOverloads(overloads) = &target.kind else {
            return None;
        };
        let mut seen = HashSet::new();
        let complete = overloads.len() == target.identities.len()
            && overloads.iter().zip(&target.identities).all(|(overload, identity)| {
                identity.as_ref().is_some_and(|identity| {
                    identity.kind == SemanticSourceTargetKind::Function
                        && matches!(identity.origin, SymbolOrigin::Package { .. })
                        && overload.identity.as_ref() == Some(identity)
                        && seen.insert(identity.clone())
                })
            });
        if !complete {
            self.errors.push(self.reexport_call_error(name, &target, callee.span));
            return Some(ResolvedType::Unknown);
        }

        // ---- Ordinary unique-candidate selection ----
        let errors_before = self.errors.len();
        let result = self.validate_function_overload_call_with_callee_span(
            name,
            overloads,
            type_args,
            args,
            span,
            Some(callee.span),
            expected,
        );
        if self.errors.len() != errors_before {
            return Some(result);
        }
        let selected = self.type_info.resolved_identity(callee.span).cloned();
        let Some((canonical, overload)) = selected.as_ref().and_then(|identity| {
            overloads
                .iter()
                .find(|overload| overload.identity.as_ref() == Some(identity))
                .map(|overload| (identity.clone(), overload))
        }) else {
            self.errors.push(self.reexport_call_error(name, &target, callee.span));
            return Some(ResolvedType::Unknown);
        };
        self.type_info.calls.body_ir_reexport_calls.insert(
            span,
            BodyIrReexportCallInfo {
                canonical,
                parameters: overload.info.params.clone(),
            },
        );
        self.retain_body_ir_async_call_target(overload.info.is_async, name, span, callee.span, errors_before);
        Some(result)
    }

    /// Explain an unproven facade endpoint before Body IR can expose its internal missing-target refusal.
    /// A declaration without a unique published identity never gains executable authority from the written name.
    fn reexport_call_error(&self, name: &str, target: &PublishedReexport, span: Span) -> CompileError {
        let facade = self
            .import_binding_path(name)
            .map(|path| path.join("."))
            .unwrap_or_default();
        let declaring = target.identities.iter().flatten().next().map_or_else(
            || format!("pub::{}", target.library),
            |identity| match &identity.origin {
                SymbolOrigin::Package { library, module_path } => std::iter::once(format!("pub::{library}"))
                    .chain(module_path.iter().cloned())
                    .collect::<Vec<_>>()
                    .join("."),
                _ => format!("pub::{}", target.library),
            },
        );
        CompileError::type_error(
            format!(
                "Re-exported function '{name}' through facade '{facade}' has no unique checked target '{}' in declaring module '{declaring}'",
                target.member,
            ),
            span,
        )
    }

    /// Follow a source import only while its active binding is the unresolved module selected by collection.
    fn source_reexport_target(&mut self, name: &str) -> Option<PublishedReexport> {
        let module_path = self.module_namespace_path(name)?;
        self.import_binding_path(name).filter(|path| **path == module_path)?;
        let (member, segments) = module_path.split_last()?;
        let import = ImportPath::simple(segments.to_vec());
        let base = self.current_module_path.clone().unwrap_or_default();
        self.body_ir_reexport_target(&base, &import, member)
    }

    /// Retain public-library endpoints once during dependency-member collection. These explicit links supplement
    /// the frozen source-only re-export cache without changing symbols, import selection or legacy metadata.
    pub(in crate::typechecker) fn retain_body_ir_dependency_pub_reexports(
        &mut self,
        module_name: &str,
        program: &Program,
        public_only: bool,
    ) {
        let mut links = HashMap::new();
        for declaration in &program.declarations {
            let Declaration::Import(import) = &declaration.node else {
                continue;
            };
            if public_only && import.visibility != Visibility::Public {
                continue;
            }
            let ImportKind::PubFrom { library, path, items } = &import.kind else {
                continue;
            };
            let mut segments = vec![crate::typechecker::PUBLIC_LIBRARY_NAMESPACE.to_owned(), library.clone()];
            segments.extend(path.iter().cloned());
            let target = ImportPath::simple(segments);
            for item in items {
                links.insert(
                    item.alias.as_ref().unwrap_or(&item.name).clone(),
                    (target.clone(), item.name.clone()),
                );
            }
        }
        self.body_ir_dependency_pub_reexports
            .insert(module_name.to_owned(), Arc::new(links));
    }

    /// Lend the published callable at the end of a checked source facade chain. Authored source declarations and
    /// unresolved paths without a published compiled root contribute no callable receipt.
    fn body_ir_reexport_target(
        &mut self,
        base: &[String],
        module: &ImportPath,
        member: &str,
    ) -> Option<PublishedReexport> {
        let DependencyMemberDestination::External {
            module,
            member,
            through_facade: true,
        } = self.walk_dependency_member_links(base, module, member, true).ok()?
        else {
            return None;
        };
        let [root, library, public_path @ ..] = module.segments.as_slice() else {
            return None;
        };
        if module.parent_levels != 0 || module.is_absolute || root != crate::typechecker::PUBLIC_LIBRARY_NAMESPACE {
            return None;
        }
        // The link directory is borrowed from this checker; own only its selected endpoint before the ordinary
        // namespace resolver populates provider type and bound caches. These names move into the call receipt.
        let library = library.clone();
        let member = member.to_owned();
        let public_path = public_path.to_vec();
        let resolved = self
            .resolve_pub_library_module_symbol_member(&library, &public_path, &member)
            .ok()
            .flatten()?;
        let identities = match &resolved.kind {
            SymbolKind::Function(_) => vec![resolved.canonical],
            SymbolKind::FunctionOverloads(overloads) => {
                overloads.iter().map(|overload| overload.identity.clone()).collect()
            }
            _ => return None,
        };
        Some(PublishedReexport {
            library,
            member,
            kind: resolved.kind,
            identities,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, ImportPath, Program, TypeChecker};
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;

    /// A finite chain reaches the same published callable regardless of its length; a new graph whose links loop
    /// supplies no callable. Each graph retains its own immutable link directory.
    #[test]
    fn published_call_through_long_source_facade() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let source = program(concat!(
            "pub def value[T](mut values: list[int], item: T, count: int = 1) -> T:\n",
            "    values.append(count)\n    return item\n",
        ))?;
        let mut provider = TypeChecker::new();
        provider.set_current_package_identity(Some("provider".into()));
        provider.set_current_module_path(Some(vec!["lib".into()]));
        provider
            .check_test_program(&source)
            .map_err(|errors| format!("{errors:?}"))?;
        let exports = crate::library_exports::collect_checked_public_exports(&source, &provider);
        let manifest = LibraryManifest::from_checked_exports("provider", "0.1.0", &exports);
        manifest.write_checked_interface(&directory.path().join("provider.incnlib"))?;

        let loaves = Arc::new(LoafIndex::new([LoafIndex::dependency(
            "provider",
            "provider",
            directory.path(),
        )?])?);
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::clone(&loaves));
        let terminal = program("pub from pub::provider import value\n")?;
        checker.cache_dependency_member_symbols("terminal", &terminal, true);
        let head = add_facade_chain(&mut checker, "terminal")?;

        let target = checker
            .body_ir_reexport_target(&[], &head, "value")
            .ok_or("the long facade did not preserve its published callable")?;
        assert_eq!(target.library, "provider");
        assert_eq!(target.member, "value");
        assert_published_facade_calls(&loaves, &terminal)?;
        assert_source_facade_calls()?;
        assert_missing_published_identity(&manifest)?;

        let mut loop_checker = TypeChecker::new();
        loop_checker.set_loaves(loaves);
        let loop_program = program(&format!("pub from {} import value\n", head.segments[0]))?;
        loop_checker.cache_dependency_member_symbols("terminal", &loop_program, true);
        let loop_head = add_facade_chain(&mut loop_checker, "terminal")?;
        assert!(loop_checker.body_ir_reexport_target(&[], &loop_head, "value").is_none());
        assert!(checker.body_ir_reexport_target(&[], &head, "value").is_some());
        Ok(())
    }

    /// Exercise inferred and written generics, mutable slots and default binding through one and two facades.
    /// A wrong argument is checked at the same boundary as a direct imported call, before any callable fact is granted.
    fn assert_published_facade_calls(
        loaves: &Arc<LoafIndex>,
        terminal: &Program,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let relay = program("pub from terminal import value\n")?;
        for module in ["terminal", "relay"] {
            let source = program(&format!(
                concat!(
                    "from {} import value\n\ndef main() -> int:\n",
                    "    mut values = [1]\n    first = value(values, 17)\n",
                    "    return first + value[int](values, 20, count=2)\n",
                ),
                module
            ))?;
            let mut checker = retained_facade_checker(loaves, terminal, &relay);
            checker
                .check_test_program(&source)
                .map_err(|errors| format!("{module}: {errors:?}"))?;
            let facts = checker.into_type_info();
            assert_eq!(facts.calls.body_ir_reexport_calls.len(), 2, "{module}");
            for (span, call) in &facts.calls.body_ir_reexport_calls {
                assert_eq!(call.canonical.declaration_name, "value");
                assert_eq!(facts.expr_type(*span), Some(&crate::symbols::ResolvedType::Int));
                let parameters = facts.call_site_callable_params(*span).ok_or("missing checked slots")?;
                assert!(parameters[0].is_mut);
                assert_eq!(
                    facts.calls.call_site_monomorph_type_args.get(span).map(Vec::as_slice),
                    Some([crate::symbols::ResolvedType::Int].as_slice())
                );
            }
            let invalid = program(&format!(
                "from {module} import value\n\ndef main() -> None:\n    mut values = [1]\n    _ = value(values, 2, count=\"bad\")\n"
            ))?;
            let mut checker = retained_facade_checker(loaves, terminal, &relay);
            assert!(checker.check_test_program(&invalid).is_err());
            assert!(checker.type_info.calls.body_ir_reexport_calls.is_empty());
        }
        Ok(())
    }

    /// Manifest admission rejects a missing declaration graph; the checker's own refusal identifies both endpoints.
    fn assert_missing_published_identity(manifest: &LibraryManifest) -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut incomplete = manifest.clone();
        incomplete.contract_metadata.identity_graph = Default::default();
        let written = incomplete.write_checked_interface(&directory.path().join("provider.incnlib"));
        let refusal = match written {
            Ok(()) => LoafIndex::dependency("provider", "provider", directory.path())
                .err()
                .ok_or("an incomplete published identity graph was admitted")?
                .to_string(),
            Err(error) => error.to_string(),
        };
        assert!(refusal.contains("identity graph"), "{refusal}");
        let mut checker = TypeChecker::new();
        let symbol = crate::symbols::Symbol {
            name: "value".into(),
            kind: crate::symbols::SymbolKind::Module(crate::symbols::ModuleInfo {
                path: vec!["relay".into(), "value".into()],
                is_python: false,
            }),
            span: crate::ast::Span::default(),
            scope: 0,
        };
        checker
            .symbols
            .define_import_binding_at_path(symbol, None, vec!["relay".into(), "value".into()]);
        let target = super::PublishedReexport {
            library: "provider".into(),
            member: "value".into(),
            identities: vec![None],
            kind: checker
                .pub_library_function_symbol(manifest, "value")
                .ok_or("provider has no function signature")?,
        };
        let error = checker.reexport_call_error("value", &target, crate::ast::Span::default());
        assert!(
            error.message.contains("value")
                && error.message.contains("facade 'relay.value'")
                && error.message.contains("declaring module 'pub::provider'"),
            "{error:?}"
        );
        Ok(())
    }

    /// Prepare a retained facade directory without activating the provider imports into lexical symbols.
    /// This is the source-facade route used when an installed Loaf supplies the terminal declaration.
    fn retained_facade_checker(loaves: &Arc<LoafIndex>, terminal: &Program, relay: &Program) -> TypeChecker {
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::clone(loaves));
        for (name, source) in [("terminal", terminal), ("relay", relay)] {
            checker.register_dependency_module_path_segments(name, vec![name.to_owned()]);
            checker.shared_dependency_reexport_links(name, source);
            checker.retain_body_ir_dependency_pub_reexports(name, source, true);
            checker
                .dependency_exports
                .insert(name.into(), crate::module::exported_symbols(source).into());
        }
        checker
    }

    /// Source facades retain the same generic function and generic method identities as the declaring module.
    fn assert_source_facade_calls() -> Result<(), Box<dyn std::error::Error>> {
        let declaration = program(concat!(
            "pub def value[T](mut values: list[int], item: T) -> T:\n",
            "    values.append(1)\n    return item\n",
            "pub model Holder:\n    pub number: int\n",
            "    pub def keep[T](self, item: T) -> T:\n        return item\n",
        ))?;
        let facade = program("pub from declaration import value, Holder\n")?;
        let relay = program("pub from facade import value, Holder\n")?;
        for module in ["facade", "relay"] {
            let source = program(&format!(
                concat!(
                    "from {} import value, Holder\n\ndef main() -> int:\n",
                    "    mut values = [1]\n    holder = Holder(number=2)\n",
                    "    return holder.keep(value(values, 17))\n",
                ),
                module
            ))?;
            let mut checker = TypeChecker::new();
            checker
                .check_test_program_with_imports(
                    &source,
                    &[("declaration", &declaration), ("facade", &facade), ("relay", &relay)],
                )
                .map_err(|errors| format!("{module}: {errors:?}"))?;
            let identities = &checker.type_info.references.resolved_identities;
            for name in ["value", "keep"] {
                assert!(
                    identities.values().any(|id| id.declaration_name == name),
                    "{module}: {name}"
                );
            }
        }
        Ok(())
    }

    /// Collect each facade through the normal source dependency collector and return the head's import path.
    fn add_facade_chain(checker: &mut TypeChecker, terminal: &str) -> Result<ImportPath, Box<dyn std::error::Error>> {
        let mut next = terminal.to_owned();
        for index in (0..24).rev() {
            let name = format!("facade{index}");
            let source = program(&format!("pub from {next} import value\n"))?;
            checker.cache_dependency_member_symbols(&name, &source, true);
            next = name;
        }
        Ok(ImportPath::simple(vec![next]))
    }

    /// Parse the same source syntax collected by an ordinary dependency activation.
    fn program(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}").into())
    }
}
