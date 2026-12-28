//! Resolve published calls through retained source facade links and preserve their selected declaration facts.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::TypeChecker;
use crate::ast::{
    CallArg, Declaration, Expr, ImportKind, ImportPath, ParamKind, Program, Span, Spanned, Type, Visibility,
};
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
    /// Check an overloaded function reached through a source-module bridge with the ordinary overload selector.
    /// Every candidate must retain a distinct published identity before selection; only a uniquely checked call
    /// contributes executable facts. Source shadows and unresolved/private endpoints never grant a callable.
    #[allow(clippy::too_many_arguments)] // The call and its contextual result remain independent checker inputs.
    pub(in crate::typechecker::check_expr) fn check_source_reexport_overload_call(
        &mut self,
        callee: &Spanned<Expr>,
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        expected: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        let Expr::Ident(name) = &callee.node else { return None };
        let target = self.source_reexport_target(name)?;
        if !matches!(target.kind, SymbolKind::FunctionOverloads(_)) {
            return None;
        }
        let Some(SymbolKind::FunctionOverloads(overloads)) =
            self.lookup_pub_library_symbol_member(&target.library, &target.member)
        else {
            self.errors.push(CompileError::type_error(
                format!("Published overload set '{name}' has no checked provider signatures"),
                callee.span,
            ));
            return Some(ResolvedType::Unknown);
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
            self.errors.push(CompileError::type_error(
                format!("Published overload set '{name}' has incomplete or conflicting declaration identities"),
                callee.span,
            ));
            return Some(ResolvedType::Unknown);
        }

        // ---- Ordinary unique-candidate selection ----
        let errors_before = self.errors.len();
        let result = self.validate_function_overload_call_with_callee_span(
            name,
            &overloads,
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
            self.errors.push(CompileError::type_error(
                format!("Published call '{name}' did not retain its selected overload identity"),
                callee.span,
            ));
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

    /// Follow a source import only while its active binding is the unresolved module selected by collection.
    fn source_reexport_target(&self, name: &str) -> Option<PublishedReexport> {
        let module_path = self.module_namespace_path(name)?;
        let path = self.import_binding_path(name).filter(|path| **path == module_path)?;
        let (member, segments) = path.split_last()?;
        let import = ImportPath::simple(segments.to_vec());
        let base = self.current_module_path.as_deref().unwrap_or_default();
        self.body_ir_reexport_target(base, &import, member)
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

    /// Validate an unresolved imported placeholder against one closed manifest signature, retaining only Body IR
    /// target, parameter and result facts. Invalid calls, shadows, defaults, spreads and generic or async signatures
    /// remain unproven; ordinary symbols, expression snapshots and diagnostics are never changed.
    pub(in crate::typechecker::check_expr) fn retain_body_ir_reexport_call(
        &mut self,
        expression: &Spanned<Expr>,
        errors_before: usize,
        returned: &ResolvedType,
    ) {
        if self.errors.len() != errors_before || *returned != ResolvedType::Unknown {
            return;
        }
        // ---- Selected imported binding ----
        let Expr::Call(callee, type_args, arguments) = &expression.node else {
            return;
        };
        let Expr::Ident(name) = &callee.node else {
            return;
        };
        if !type_args.is_empty() || self.type_info.resolved_identity(callee.span).is_some() {
            return;
        }
        let Some(target) = self.source_reexport_target(name) else {
            return;
        };
        let SymbolKind::Function(signature) = target.kind else {
            return;
        };
        let [Some(canonical)] = target.identities.as_slice() else {
            return;
        };
        if canonical.kind != SemanticSourceTargetKind::Function
            || !matches!(canonical.origin, SymbolOrigin::Package { .. })
        {
            return;
        }

        // ---- Validated fixed arguments ----
        if signature.is_async
            || !signature.type_params.is_empty()
            || !fixed_scalar(&signature.return_type)
            || arguments.len() != signature.params.len()
        {
            return;
        }
        for (argument, parameter) in arguments.iter().zip(&signature.params) {
            let CallArg::Positional(value) = argument else {
                return;
            };
            if parameter.kind != ParamKind::Normal
                || parameter.is_mut
                || parameter.has_default
                || parameter.is_partial_preset
                || !fixed_scalar(&parameter.ty)
                || self.body_ir_checked_value_type(value.span) != Some(&parameter.ty)
            {
                return;
            }
        }
        let key = expression.span;
        self.type_info.calls.body_ir_reexport_calls.insert(
            key,
            BodyIrReexportCallInfo {
                canonical: canonical.clone(),
                parameters: signature.params,
            },
        );
        self.type_info
            .calls
            .body_ir_call_result_types
            .insert(key, signature.return_type);
    }

    /// Lend the published callable at the end of a checked source facade chain. Authored source declarations and
    /// unresolved paths without a published compiled root contribute no callable receipt.
    fn body_ir_reexport_target(&self, base: &[String], module: &ImportPath, member: &str) -> Option<PublishedReexport> {
        let DependencyMemberDestination::External {
            module,
            member,
            through_facade: true,
        } = self.walk_dependency_member_links(base, module, member, true).ok()?
        else {
            return None;
        };
        let [root, library] = module.segments.as_slice() else {
            return None;
        };
        if module.parent_levels != 0 || module.is_absolute || root != crate::typechecker::PUBLIC_LIBRARY_NAMESPACE {
            return None;
        }
        let manifest = self.loaves.manifest(library)?;
        let kind = self.pub_library_function_symbol(manifest, member)?;
        let identities = manifest
            .contract_metadata
            .identity_graph
            .function_identities_for_public_name(member);
        Some(PublishedReexport {
            library: library.clone(),
            member: member.to_owned(),
            kind,
            identities,
        })
    }
}

/// The bounded contract carries only primitive scalar values without nominal remapping or type inference.
fn fixed_scalar(ty: &ResolvedType) -> bool {
    matches!(
        ty,
        ResolvedType::Int | ResolvedType::Float | ResolvedType::Bool | ResolvedType::Str | ResolvedType::Unit
    )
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
        let source = program("pub def value() -> int:\n    return 17\n")?;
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

        let mut loop_checker = TypeChecker::new();
        loop_checker.set_loaves(loaves);
        let loop_program = program(&format!("pub from {} import value\n", head.segments[0]))?;
        loop_checker.cache_dependency_member_symbols("terminal", &loop_program, true);
        let loop_head = add_facade_chain(&mut loop_checker, "terminal")?;
        assert!(loop_checker.body_ir_reexport_target(&[], &loop_head, "value").is_none());
        assert!(checker.body_ir_reexport_target(&[], &head, "value").is_some());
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
